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

const UNBORN_BRANCH_RE = /unborn branch '([^']+)'/;

/**
 * Classifies a Pair isolation failure text into a recovery-relevant issue.
 * Recognizes both the current Core messages and legacy ones, so older remote/WSL daemons
 * are still handled without surfacing raw git stderr.
 * Returns `{ kind: "no_commits", branch: string|null }`, `{ kind: "not_git_repo" }` or null.
 */
export function classifyPairIsolationError(text) {
  const s = String(text ?? "");
  if (!s.trim()) return null;
  const unborn = UNBORN_BRANCH_RE.exec(s);
  if (
    s.includes("repository has no commits yet")
    || s.includes("repository has no HEAD commit")
    || s.includes("ambiguous argument 'HEAD'")
    || Boolean(unborn)
  ) {
    return { kind: "no_commits", branch: unborn ? unborn[1] : null };
  }
  if (s.includes("not a Git repository") || s.includes("not inside a Git work tree")) {
    return { kind: "not_git_repo" };
  }
  return null;
}

/**
 * Bilingual recovery copy for a classified Pair isolation issue, tailored to binding a
 * sub-agent. `tr` is the caller's `(en, zh) => string` helper so the dialog and the sidebar
 * share one wording. `canInitEmptyCommit` is true only when an empty root commit is a valid
 * recovery (an unborn branch), never for a non-Git directory.
 */
export function pairIsolationGuidance(issue, { cwd = "", mainLabel = "", tr = (en) => en } = {}) {
  if (!issue || !issue.kind) return null;
  const dir = String(cwd || "").trim();
  const dirZh = dir ? `\n工作目录：${dir}` : "";
  const dirEn = dir ? `\nDirectory: ${dir}` : "";
  if (issue.kind === "no_commits") {
    const branch = issue.branch ? ` '${issue.branch}'` : "";
    return {
      kind: "no_commits",
      branch: issue.branch || null,
      branchLabel: branch,
      mainLabel: String(mainLabel || "").trim(),
      title: tr(
        "Cannot bind sub-agent: this repository has no commits yet",
        "无法绑定副手：该仓库尚未有任何提交",
      ),
      detail: tr(
        `This directory was initialized with \`git init\` but has no commits yet, and Pair needs at least one commit (HEAD) to create its isolated worktree.${dirEn}`,
        `该目录已执行 git init，但还没有任何提交记录（No commits yet），而 Pair 需要一个已有提交（HEAD）才能创建隔离工作区。${dirZh}`,
      ),
      askMainPrompt: tr(
        `I want to bind a Pair sub-agent in ${dir || "the current directory"}, but this Git repository has no commits yet. Please review the files, add a sensible \`.gitignore\` for build/cache artifacts (for example \`__pycache__/\`, \`node_modules/\`), and make an initial commit. Let me know once it is ready so I can bind the sub-agent again.`,
        `我需要在${dir || "当前目录"}绑定 Pair 副手，但当前 Git 仓库仅初始化了，还没有任何提交记录（No commits yet）。请帮我检查目录中的文件，通过 .gitignore 合理忽略临时缓存与构建产物（如 __pycache__/、node_modules/ 等），然后完成一次初始提交（initial commit），完成后告诉我以便我重新绑定副手。`,
      ),
      canInitEmptyCommit: true,
    };
  }
  return {
    kind: "not_git_repo",
    branch: null,
    branchLabel: "",
    mainLabel: String(mainLabel || "").trim(),
    title: tr(
      "Cannot bind sub-agent: this directory is not a Git repository",
      "无法绑定副手：该目录不是 Git 仓库",
    ),
    detail: tr(
      `Pair needs an isolated Git worktree, but this directory is not a Git repository. Initialize Git and make at least one initial commit first.${dirEn}`,
      `Pair 需要隔离的 Git 工作区，但当前目录尚未初始化 Git 仓库。请先初始化 Git 并完成至少一次初始提交。${dirZh}`,
    ),
    askMainPrompt: tr(
      `I want to bind a Pair sub-agent in ${dir || "the current directory"}, but it is not a Git repository yet. Please run \`git init\`, add a sensible \`.gitignore\` for build/cache artifacts, and make an initial commit with the existing files. Let me know once it is ready so I can bind the sub-agent again.`,
      `我需要在${dir || "当前目录"}绑定 Pair 副手，但当前目录尚未初始化 Git 仓库。请帮我在当前目录执行 git init，按需添加合理的 .gitignore（忽略临时缓存与构建产物），并将现有代码文件做一次初始提交（initial commit），完成后告诉我以便我重新绑定副手。`,
    ),
    canInitEmptyCommit: false,
  };
}
