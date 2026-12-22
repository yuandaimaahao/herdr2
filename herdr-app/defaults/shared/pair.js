// Used by the Pair dialog, /pair commands, and eager/pending-row starts from the Agents sidebar.
export function manualPairHint(tr) {
  return tr(
    "This agent was started manually in a shell and cannot add or start a worker. To load Pair hooks, click + (New agent or terminal) in Herdr2, choose an agent, then add a worker in the new session.",
    "当前主智能体由终端命令手动启动，无法添加或启动 Pair。请点击 Herdr2 标签栏的「+」（新建智能体或终端），选择智能体以加载 Pair 钩子，再到新会话中添加 Pair。",
  );
}

export const PAIR_SUPPORTED_CLI_KEYS = new Set([
  "claude",
  "codex",
  "antigravity",
  "agy",
  "zcode",
  "codebuddy",
  "codebuddy-code",
  "cbc",
  "codebuddy-cli",
  "dsh-tui",
  "dsh",
  "dst",
]);

function qualifyPeerAddr(rawAddr, curAddr) {
  const raw = String(rawAddr || "").trim();
  if (!raw || raw.includes("/")) return raw;
  const cur = String(curAddr || "").trim();
  const slash = cur.lastIndexOf("/");
  return slash > 0 ? `${cur.slice(0, slash + 1)}${raw}` : raw;
}

export function isPairMainCapable(term, paneInfo = null) {
  if (!term && !paneInfo) return false;
  const labels = term?.labels;
  const lineageKind = String(term?.lineage?.kind || "").toLowerCase().replace("_", "-");
  if (lineageKind === "side-chat") return false;
  const role = labels?.["pair.role"];
  if (role === "sub" || role === "reviewer" || role === "explorer") return false;
  if (String(labels?.["drove.worker"] || "").trim() || String(labels?.["drove.run"] || "").trim()) return false;
  if (String(labels?.["pair.agent"] || "").trim()) return true;
  const addr = String(term?.address || paneInfo?.terminal || "").trim();
  const localAddr = addr.includes("/") ? addr.slice(addr.lastIndexOf("/") + 1) : addr;
  if (Boolean(term?.acp || paneInfo?.acp) || /^a\d+$/.test(localAddr)) return true;
  const prog = paneInfo?.program ?? term?.program ?? null;
  if (typeof prog?.pairCapable === "boolean") return prog.pairCapable;
  const progKey = String(prog?.key || term?.report?.app || "").trim().toLowerCase();
  return PAIR_SUPPORTED_CLI_KEYS.has(progKey);
}

function pairPhaseDotColor(phase) {
  if (phase === "dispatching") return "#3b82f6";
  if (phase === "reviewing") return "#06b6d4";
  if (["blocked", "changes_requested", "pending", "taken_over", "rejected"].includes(phase)) return "#f59e0b";
  if (["error", "verify_failed", "workspace_changed", "recovery_failed", "timeout"].includes(phase)) return "#ef4444";
  return "#22c55e";
}

/**
 * Resolves the focused main session's Pair state (or a focused Pair child's explicit `pair.main`).
 * Never guesses another session when the focus is on a plain terminal or nothing is focused.
 */
export function resolvePairUiState({
  spaces = [],
  agents = [],
  terminals = [],
  panes = [],
  focused = null,
} = {}) {
  const spaceList = Array.isArray(spaces) ? spaces : [];
  const agentList = Array.isArray(agents) ? agents : [];
  const termList = Array.isArray(terminals) ? terminals : [];
  const paneList = Array.isArray(panes) ? panes : [];

  const liveTerms = termList.filter((t) => t?.address && t.state !== "finished" && !t.labels?.["herdr.trashed"]);
  const termByAddr = new Map(liveTerms.map((t) => [t.address, t]));
  const paneByTerm = new Map(paneList.filter((p) => p?.terminal).map((p) => [p.terminal, p]));

  const rawFocusedAddr =
    focused?.shown
    || focused?.terminal
    || paneList.find((p) => p?.focused && p?.terminal)?.terminal
    || agentList.find((a) => a?.focused && a?.address)?.address
    || focused?.agent
    || null;

  let targetAddr = rawFocusedAddr;
  const focusedTerm = rawFocusedAddr ? termByAddr.get(rawFocusedAddr) : null;
  const focusedRole = focusedTerm?.labels?.["pair.role"];
  if (focusedRole === "sub" || focusedRole === "reviewer" || focusedRole === "explorer") {
    targetAddr = qualifyPeerAddr(focusedTerm?.labels?.["pair.main"], focusedTerm.address) || null;
  }

  const targetTerm = targetAddr ? termByAddr.get(targetAddr) ?? null : null;
  const targetMain = targetTerm && isPairMainCapable(targetTerm, paneByTerm.get(targetTerm.address) ?? null)
    ? targetTerm.address
    : null;
  const mainTerm = targetMain ? targetTerm : null;
  const pairAgent = String(mainTerm?.labels?.["pair.agent"] || "").trim();
  const pairStatus = String(mainTerm?.labels?.["pair.status"] || "").trim().toLowerCase();
  const pairPhase = String(
    mainTerm?.labels?.["pair.phase"] || (mainTerm?.labels?.["pair.takeover"] === "1" ? "taken_over" : pairStatus),
  ).trim().toLowerCase();

  return {
    hasSpaces: spaceList.length > 0,
    targetMain,
    bound: Boolean(pairAgent),
    pairAgent,
    pairPhase,
    pairRevAgent: String(mainTerm?.labels?.["pair.reviewer.agent"] || "").trim(),
    dotColor: pairAgent ? pairPhaseDotColor(pairPhase) : null,
  };
}
