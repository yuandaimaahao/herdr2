import * as path from "node:path";
import { GitRepoProbe, normalizeFsPath } from "./gitContent";
import { tr } from "./i18n";
import { CheckpointMeta, H2TargetRecord } from "./types";

export interface TargetCandidate {
  address: string;
  kind: "acp" | "cli";
  name: string;
  status: string;
  live: boolean;
  turn: number;
  cwd: string;
  matchScope: "workspace" | "sibling_worktree" | "other";
  pairRole?: string;
  pairAgent?: string;
  label: string;
  description: string;
}

export function extractTargetStatus(rec: H2TargetRecord): string {
  if (typeof rec.status === "string" && rec.status) {
    return rec.status;
  }
  if (rec.status && typeof rec.status === "object" && typeof rec.status.state === "string") {
    return rec.status.state;
  }
  if (rec.state === "finished") {
    return "ended";
  }
  return "idle";
}

export function isTargetLive(rec: H2TargetRecord): boolean {
  if (rec.state === "finished" || rec.state === "exited") {
    return false;
  }
  const st = extractTargetStatus(rec);
  return st !== "ended" && st !== "exited";
}

export function effectiveTargetCwd(rec: H2TargetRecord): string {
  const candidates = [
    rec.lineage?.worktree_path,
    rec.foreground?.cwd,
    rec.last_cwd,
    rec.cwd,
  ];
  for (const c of candidates) {
    if (typeof c === "string" && c.trim()) {
      return normalizeFsPath(c.trim());
    }
  }
  return "";
}

function isSameOrSubpath(parentDir: string, childDir: string): boolean {
  if (!parentDir || !childDir) {
    return false;
  }
  const p = parentDir.replace(/[\\/]+$/, "");
  const c = childDir.replace(/[\\/]+$/, "");
  if (process.platform === "win32") {
    const pl = p.toLowerCase();
    const cl = c.toLowerCase();
    return cl === pl || cl.startsWith(pl + "\\") || cl.startsWith(pl + "/");
  }
  return c === p || c.startsWith(p + "/");
}

function statusPriority(status: string, live: boolean): number {
  if (!live) {
    return 0;
  }
  switch (status) {
    case "working":
      return 5;
    case "blocked":
      return 4;
    case "done":
      return 3;
    case "idle":
      return 2;
    default:
      return 1;
  }
}

export function rankWorkspaceTargets(
  agents: H2TargetRecord[],
  terminals: H2TargetRecord[],
  workspacePath: string,
  repo: GitRepoProbe | null,
): TargetCandidate[] {
  const normWs = workspacePath ? normalizeFsPath(workspacePath) : "";
  const repoTop = repo?.toplevel ? normalizeFsPath(repo.toplevel) : normWs;
  const commonParent = repo?.commonDir ? normalizeFsPath(path.dirname(repo.commonDir)) : "";

  const seen = new Set<string>();
  const out: TargetCandidate[] = [];

  const collect = (rec: H2TargetRecord, kind: "acp" | "cli") => {
    if (!rec?.address || seen.has(rec.address)) {
      return;
    }
    if (rec.labels?.["herdr.trashed"]) {
      return;
    }
    const lineageKind = (rec.lineage?.kind || "").toLowerCase().replace("_", "-");
    if (lineageKind === "side-chat") {
      return;
    }
    seen.add(rec.address);

    const cwd = effectiveTargetCwd(rec);
    const live = isTargetLive(rec);
    const status = extractTargetStatus(rec);
    const turn = Number(rec.turn ?? 0) || 0;
    const pairRole = rec.labels?.["pair.role"];
    const pairAgent = rec.labels?.["pair.agent"];

    let matchScope: "workspace" | "sibling_worktree" | "other" = "other";
    if (repoTop && cwd && (isSameOrSubpath(repoTop, cwd) || isSameOrSubpath(cwd, repoTop))) {
      matchScope = "workspace";
    } else if (normWs && cwd && (isSameOrSubpath(normWs, cwd) || isSameOrSubpath(cwd, normWs))) {
      matchScope = "workspace";
    } else if (commonParent && cwd && isSameOrSubpath(commonParent, cwd)) {
      matchScope = "sibling_worktree";
    }

    const rawName =
      rec.labels?.["herdr.name"]?.trim() ||
      rec.name?.trim() ||
      rec.digest?.title?.trim() ||
      rec.agent_type?.trim() ||
      rec.foreground?.name?.trim() ||
      rec.title?.trim() ||
      rec.address;

    const kindBadge = kind === "acp" ? "ACP" : "CLI";
    const roleTag = pairRole === "sub" ? " [pair-sub]" : pairRole === "reviewer" ? " [reviewer]" : "";
    const label = `${rec.address} · ${rawName}${roleTag}`;
    const scopeTag =
      matchScope === "workspace"
        ? tr("current workspace", "当前工作区")
        : matchScope === "sibling_worktree"
          ? tr("worktree", "关联工作树")
          : cwd || tr("other", "其他目录");
    const stateTag = live ? status : tr("ended", "已结束");
    const description = `[${kindBadge}] ${stateTag} · T${turn} · ${scopeTag}`;

    out.push({
      address: rec.address,
      kind,
      name: rawName,
      status,
      live,
      turn,
      cwd,
      matchScope,
      pairRole,
      pairAgent,
      label,
      description,
    });
  };

  for (const a of agents) {
    collect(a, "acp");
  }
  for (const t of terminals) {
    collect(t, "cli");
  }

  const scopeRank = (s: TargetCandidate["matchScope"]) => (s === "workspace" ? 3 : s === "sibling_worktree" ? 2 : 1);
  const roleRank = (r?: string) => (r === "sub" || r === "reviewer" ? 0 : 1);

  out.sort((a, b) => {
    const sr = scopeRank(b.matchScope) - scopeRank(a.matchScope);
    if (sr !== 0) {
      return sr;
    }
    if (a.live !== b.live) {
      return a.live ? -1 : 1;
    }
    const rr = roleRank(b.pairRole) - roleRank(a.pairRole);
    if (rr !== 0) {
      return rr;
    }
    // Prefer sessions that actually have turns / agent activity over idle plain shells with 0 turns
    const aHasTurns = a.turn > 0 ? 1 : 0;
    const bHasTurns = b.turn > 0 ? 1 : 0;
    if (aHasTurns !== bHasTurns) {
      return bHasTurns - aHasTurns;
    }
    const sp = statusPriority(b.status, b.live) - statusPriority(a.status, a.live);
    if (sp !== 0) {
      return sp;
    }
    return b.turn - a.turn || a.address.localeCompare(b.address);
  });

  return out;
}

// --- Pure Checkpoint Timeline Helpers (1:1 parity with `herdr-app/defaults/mods/checkpoints/main.js`) ---

export function normalizeVisibleCheckpoints(rawList: CheckpointMeta[] | undefined, includeInitialZero = false): CheckpointMeta[] {
  const list = Array.isArray(rawList) ? [...rawList] : [];
  const sorted = list
    .filter((c) => c !== null && c !== undefined && Number.isFinite(Number(c.turn)) && Number(c.turn) >= 0)
    .sort((a, b) => Number(a.turn) - Number(b.turn) || Number(a.ts_ms ?? 0) - Number(b.ts_ms ?? 0));
  if (includeInitialZero && !sorted.some((c) => Number(c.turn) === 0)) {
    sorted.unshift({
      turn: 0,
      ref_name: "",
      commit_oid: "",
      ts_ms: 0,
      synthetic: true,
      files: [],
    });
  }
  return sorted;
}

export function cleanCheckpointText(raw?: string | null): string {
  if (!raw) {
    return "";
  }
  return String(raw)
    .replace(/<ADDITIONAL_METADATA>[\s\S]*?<\/ADDITIONAL_METADATA>/gi, " ")
    .replace(/<\/?USER_REQUEST>/gi, " ")
    .replace(/<\/?pasted_content\b[^>]*>/gi, " ")
    .replace(/<\/?herdr2-handoff\b[^>]*>/gi, " ")
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();
}

export function isManualCheckpointBookmark(c?: CheckpointMeta | null): boolean {
  return Boolean(c?.label && c?.label_source !== "ai");
}

export function isCurrentCheckpoint(c: CheckpointMeta | undefined, turn: number, maxTurn: number): boolean {
  return turn === maxTurn && (turn === 0 || !isManualCheckpointBookmark(c));
}

export interface CheckpointDisplayInfo {
  primary: string;
  secondary: string | null;
  isAiLabel: boolean;
  sessionTurn: number | null;
}

export function formatCheckpointDisplay(c: CheckpointMeta | undefined, turn: number): CheckpointDisplayInfo {
  const cleanLabel = cleanCheckpointText(c?.label);
  const cleanPrompt = cleanCheckpointText(c?.prompt);
  const isAi = Boolean(cleanLabel && c?.label_source === "ai");
  const isManual = isManualCheckpointBookmark(c);
  const rawSessionTurn = Number(c?.session_turn);
  const sessionTurn = turn > 0 && Number.isFinite(rawSessionTurn) && rawSessionTurn > 0 ? rawSessionTurn : null;

  if (turn === 0) {
    return {
      primary: isManual && cleanLabel ? cleanLabel : tr("Initial state (before Turn 1)", "初始状态 (第 1 轮前)"),
      secondary: null,
      isAiLabel: false,
      sessionTurn: null,
    };
  }
  if (isManual && cleanLabel) {
    return {
      primary: cleanLabel,
      secondary: cleanPrompt && cleanPrompt !== cleanLabel ? cleanPrompt : null,
      isAiLabel: false,
      sessionTurn,
    };
  }
  if (cleanPrompt) {
    return {
      primary: cleanPrompt,
      secondary: isAi && cleanLabel && cleanLabel !== cleanPrompt ? cleanLabel : null,
      isAiLabel: isAi,
      sessionTurn,
    };
  }
  if (cleanLabel) {
    return {
      primary: cleanLabel,
      secondary: null,
      isAiLabel: isAi,
      sessionTurn,
    };
  }
  return {
    primary: tr(`Turn ${turn}`, `第 ${turn} 轮`),
    secondary: null,
    isAiLabel: false,
    sessionTurn,
  };
}

export function computePreRepoGapNotice(checkpoints: CheckpointMeta[]): string | null {
  const list = Array.isArray(checkpoints) ? checkpoints : [];
  const firstTurn = list.find((c) => c !== null && Number(c.turn) > 0 && !isManualCheckpointBookmark(c));
  if (!firstTurn) {
    return null;
  }
  const tNum = Number(firstTurn.turn);
  const sTurn = Number(firstTurn.session_turn) || 0;
  if (tNum > 1 && sTurn > 1) {
    return tr(
      `T1–T${tNum - 1} (first ${sTurn - 1} conversation turns) ran before Git repo initialization — no file snapshots`,
      `T1–T${tNum - 1}（前 ${sTurn - 1} 轮对话）在 Git 仓库初始化前完成，未生成文件快照`,
    );
  }
  if (tNum > 1) {
    return tr(
      `T1–T${tNum - 1} ran before Git repo initialization — no file snapshots`,
      `T1–T${tNum - 1} 在 Git 仓库初始化前完成，未生成文件快照`,
    );
  }
  if (sTurn > 1) {
    return tr(
      `First ${sTurn - 1} conversation turn(s) ran before Git repo initialization — snapshots start at #${sTurn}`,
      `前 ${sTurn - 1} 轮对话在 Git 仓库初始化前完成，文件快照从第 ${sTurn} 轮对话开始记录`,
    );
  }
  return null;
}
