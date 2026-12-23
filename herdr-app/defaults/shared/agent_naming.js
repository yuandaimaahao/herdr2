// Shared pure naming helpers for agents, tabs, and terminals.
// Pure ESM: no DOM, Node, or GPUI/QuickJS host APIs.

export const AUTO_TAB_NAMES = new Set([
  "terminal",
  "终端",
  "shell",
  "zsh",
  "bash",
  "sh",
  "fish",
  "nu",
  "nushell",
  "dash",
  "pwsh",
  "powershell",
  "powershell 7",
  "windows powershell",
  "cmd",
  "command prompt",
  "git bash",
  "wsl",
  "dos prompt",
  "headless",
  "claude",
  "claude code",
  "claude-code",
  "claude-agent-acp",
  "claude-code-acp",
  "codex",
  "codex-acp",
  "codex-cli",
  "antigravity",
  "antigravity cli",
  "antigravity-cli",
  "agy",
  "agy.real",
  "agy-cli",
  "opencode",
  "opencode-ai",
  "cursor",
  "cursor-agent",
  "cursor agent",
  "pi",
  "pi-acp",
  "pig",
  "omp",
  "oh-my-pi",
  "qwen",
  "qwen code",
  "qwen-code",
  "gemini",
  "gemini cli",
  "gemini-cli",
  "kimi",
  "kimi code",
  "kimi-code",
  "kimi-cli",
  "kimicodecli",
  "kiro",
  "kiro-cli",
  "qoder",
  "qodercli",
  "qoder-cli",
  "qodercn",
  "qoder-cn",
  "qoderclicn",
  "qoder-cli-cn",
  "qoder cn",
  "copilot",
  "github copilot",
  "github-copilot",
  "amp",
  "grok",
  "grok-cli",
  "grok-build",
  "hermes",
  "hermes-acp",
  "hermes-agent",
  "goose",
  "crush",
  "dsh",
  "dsh-tui",
  "dst",
  "deepseek",
  "deepseek harness",
  "zcode",
  "zcode-cli",
  "zcode-acp-server",
  "trae",
  "trae cli",
  "traecli",
  "traex",
  "trae-cli",
  "mastra code",
  "mastracode",
  "command code",
  "command-code",
  "prime",
  "prime-agent",
  "empryo",
  "muse",
  "ollama",
  "codebuddy",
  "codebuddy-code",
  "cbc",
  "codebuddy-cli",
  "glm",
  "glm-acp-agent",
  "agent",
]);

const NOISY_TITLES = new Set([
  "thinking", "working", "running", "loading", "starting", "connecting", "generating",
  "searching", "editing", "reading", "writing", "streaming", "processing", "analyzing", "executing",
  "idle", "ready", "done", "waiting", "blocked", "error", "unknown", "untitled",
  "new chat", "new session", "welcome",
  "空闲", "空闲中", "运行中", "执行中", "思考中", "处理中", "加载中", "启动中",
  "等待输入", "等待指令", "待确认", "已完成", "无任务", "暂无任务", "新对话", "新会话", "未知",
  "node", "python", "python3", "cargo", "rustc", "git", "npm", "pnpm", "yarn", "bun",
  "make", "cmake", "vim", "nvim", "nano", "less", "more", "ssh", "tmux", "screen",
  "docker", "kubectl", "sudo", "grep", "rg", "cat", "tail", "head", "top", "htop", "watch", "curl", "wget",
]);

const STARTUP_BOILERPLATE = [
  "会话启动",
  "启动会话",
  "会话已启动",
  "session start",
  "session started",
  "starting session",
  "starting new session",
  "session starting",
];

const MODEL_ONLY_TITLE = /^(?:sonnet|opus|haiku|gpt|o[1-9]|claude|gemini|qwen|glm|deepseek|kimi|llama|mistral)(?:[-._].*)?$/i;

function lowerTrim(raw) {
  return String(raw ?? "").trim().toLowerCase();
}

function isPathLike(raw) {
  return /^[~/]|^[A-Za-z]:\\/.test(String(raw ?? "").replace(/^[^\p{L}\p{N}~/]+/u, ""));
}

export function shortAddress(address) {
  const s = String(address ?? "").trim();
  const idx = s.lastIndexOf("/");
  return idx >= 0 ? s.slice(idx + 1) : s;
}

function normalizeContext(ctxOrProgramName = null, lead = null) {
  if (ctxOrProgramName && typeof ctxOrProgramName === "object") {
    const ctx = ctxOrProgramName;
    return {
      address: String(ctx.address ?? ctx.terminal ?? "").trim(),
      programName: String(ctx.programName ?? ctx.program?.name ?? "").trim(),
      programKey: String(ctx.programKey ?? ctx.program?.key ?? "").trim(),
    };
  }
  const programName = typeof ctxOrProgramName === "string" ? ctxOrProgramName : "";
  return {
    address: String(lead?.terminal ?? lead?.address ?? "").trim(),
    programName: String(programName || lead?.program?.name || "").trim(),
    programKey: String(lead?.program?.key || "").trim(),
  };
}

function stripLeadingGlyphs(text) {
  return String(text ?? "")
    .replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "")
    .replace(/^\[ [!.] \] /, "")
    .trim();
}

function stripAutoProgramPrefix(text, ctx) {
  let current = text;
  for (const sep of [" · ", " - "]) {
    const idx = current.indexOf(sep);
    if (idx <= 0) continue;
    const prefix = lowerTrim(current.slice(0, idx));
    const rest = current.slice(idx + sep.length).trim();
    if (!rest) continue;
    if (
      AUTO_TAB_NAMES.has(prefix)
      || (ctx.programName && prefix === lowerTrim(ctx.programName))
      || (ctx.programKey && prefix === lowerTrim(ctx.programKey))
    ) {
      current = rest;
      break;
    }
  }
  return current;
}

export function cleanTitle(raw, ctxOrProgramName = null, lead = null) {
  const ctx = normalizeContext(ctxOrProgramName, lead);
  const stripped = stripLeadingGlyphs(raw);
  return stripLeadingGlyphs(stripAutoProgramPrefix(stripped, ctx));
}

export function isStartupBoilerplate(raw) {
  const trimmed = lowerTrim(raw).replace(/[.…:!?。！？\s]+$/g, "");
  if (!trimmed) return false;
  if (STARTUP_BOILERPLATE.includes(trimmed)) return true;
  for (const suffix of STARTUP_BOILERPLATE) {
    if (!trimmed.endsWith(suffix)) continue;
    const prefix = trimmed.slice(0, -suffix.length).trim().replace(/[·\-:|—–,，\s]+$/g, "");
    if (!prefix || AUTO_TAB_NAMES.has(prefix)) return true;
  }
  return false;
}

function autoTokenMatches(candidate, ctx) {
  const name = lowerTrim(candidate);
  if (!name) return false;
  if (ctx.programName && name === lowerTrim(ctx.programName)) return true;
  if (ctx.programKey && name === lowerTrim(ctx.programKey)) return true;
  if (ctx.address) {
    const addr = lowerTrim(ctx.address);
    const short = lowerTrim(shortAddress(ctx.address));
    if (name === addr || (short && name === short)) return true;
  }
  return AUTO_TAB_NAMES.has(name);
}

function autoNameMatches(rawName, ctx) {
  const lower = lowerTrim(rawName);
  if (!lower) return true;
  if (autoTokenMatches(lower, ctx)) return true;
  const slash = lower.indexOf("/");
  if (slash <= 0) return false;
  const machine = lower.slice(0, slash).trim();
  if (!machine || machine === "." || machine === ".." || /\s/.test(machine)) return false;
  const suffix = lower.slice(lower.lastIndexOf("/") + 1).trim();
  if (!suffix) return false;
  if (AUTO_TAB_NAMES.has(suffix)) return true;
  if (ctx.programName && suffix === lowerTrim(ctx.programName)) return true;
  if (ctx.programKey && suffix === lowerTrim(ctx.programKey)) return true;
  if (ctx.address && suffix === lowerTrim(shortAddress(ctx.address))) return true;
  return false;
}

export function isAutoName(rawName, ctxOrProgramName = null, lead = null) {
  const name = String(rawName ?? "").trim();
  if (!name) return true;
  return autoNameMatches(name, normalizeContext(ctxOrProgramName, lead));
}

export function isAutoTabName(tab, ctxOrProgramName = null, lead = null) {
  if (!tab?.named) return true;
  return isAutoName(tab?.name, ctxOrProgramName, lead);
}

export function isAutoCustomName(rawName, ctxOrProgramName = null, lead = null) {
  return isAutoName(rawName, ctxOrProgramName, lead);
}

export function isAutoSubAgentName(rawName, ctxOrProgramName = null, lead = null) {
  const name = String(rawName ?? "").trim();
  if (!name) return true;
  const ctx = normalizeContext(ctxOrProgramName, lead);
  if (autoNameMatches(name, ctx)) return true;
  const prefixMatch = /^(?:side|fork|handoff)[-_](.+)$/i.exec(name);
  if (prefixMatch) {
    const rest = prefixMatch[1].trim();
    if (autoNameMatches(rest, ctx)) return true;
  }
  return false;
}

function isLaunchCommandTitle(live, ctx) {
  const parts = String(live ?? "").trim().toLowerCase().split(/\s+/);
  if (parts.length < 2 || !parts[1].startsWith("-")) return false;
  const base = parts[0].split(/[\\/]/).pop() || parts[0];
  const cleanCmd = base.replace(/\.exe$/i, "").replace(/\.real$/i, "");
  if (AUTO_TAB_NAMES.has(cleanCmd)) return true;
  if (ctx.programName && cleanCmd === lowerTrim(ctx.programName)) return true;
  if (ctx.programKey && cleanCmd === lowerTrim(ctx.programKey)) return true;
  return false;
}

function isModelOnlyTitle(live) {
  const lower = lowerTrim(live);
  if (!lower || lower.includes(" ")) return false;
  return MODEL_ONLY_TITLE.test(lower);
}

export function sanitizeDisplayTitle(rawTitle, ctxOrProgramName = null, lead = null) {
  const ctx = normalizeContext(ctxOrProgramName, lead);
  if (isStartupBoilerplate(rawTitle)) return "";
  const live = cleanTitle(rawTitle, ctx);
  if (!live || isStartupBoilerplate(live)) return "";
  const lower = live.toLowerCase();
  const normalized = lower.replace(/[.…:\s]+$/g, "");
  if (AUTO_TAB_NAMES.has(normalized) || NOISY_TITLES.has(normalized)) return "";
  if (autoNameMatches(live, ctx)) return "";
  if (isModelOnlyTitle(live) || isLaunchCommandTitle(live, ctx)) return "";
  if (isPathLike(rawTitle) || isPathLike(live) || live.includes("@")) return "";
  return live;
}

export function isTellingTitle(rawTitle, ctxOrProgramName = null, lead = null) {
  const ctx = normalizeContext(ctxOrProgramName, lead);
  if (isStartupBoilerplate(rawTitle)) return false;
  const live = cleanTitle(rawTitle, ctx);
  if (!live || isStartupBoilerplate(live)) return false;
  const lower = live.toLowerCase();
  const normalized = lower.replace(/[.…:\s]+$/g, "");
  const addrLower = lowerTrim(ctx.address);
  const shortAddrLower = lowerTrim(shortAddress(ctx.address));
  if (live === ctx.address || (addrLower && lower === addrLower) || (shortAddrLower && lower === shortAddrLower)) {
    return false;
  }
  if (ctx.programName && lower === lowerTrim(ctx.programName)) return false;
  if (isPathLike(rawTitle) || isPathLike(live) || live.includes("@")) return false;
  if (ctx.programKey && lower === lowerTrim(ctx.programKey)) return false;
  if (AUTO_TAB_NAMES.has(normalized) || NOISY_TITLES.has(normalized)) return false;
  if (autoNameMatches(live, ctx)) return false;
  if (isModelOnlyTitle(live) || isLaunchCommandTitle(live, ctx)) return false;
  return true;
}

export function isPathLikeTitle(raw) {
  return isPathLike(raw);
}
