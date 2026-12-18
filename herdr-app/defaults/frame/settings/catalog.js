// Shared catalog constants and pure formatting helpers for Settings.

import { shared } from "herdr";
import { UI_FEATURES } from "@herdr/shared/ui_features.js";

export const I = (name) => `frame/settings/${name}.svg`;

export const ALL_SECTIONS = [
  { id: "look", title: "Look", zh: "外观", icon: "palette" },
  { id: "keyboard", title: "Shortcuts", zh: "快捷键", icon: "keyboard" },
  { id: "machines", title: "Machines", zh: "主机", icon: "server" },
  { id: "ai", title: "AI", zh: "AI 助手", icon: "sparkles" },
  { id: "agents", title: "Agents & ACP", zh: "智能体与 ACP", icon: "bot" },
  { id: "drove", title: "Drove", zh: "Drove", icon: "layers" },
  { id: "im", title: "IM Bots", zh: "IM 机器人", icon: "messages" },
  { id: "skills", title: "Skills", zh: "Skills", icon: "sparkles" },
  { id: "alerts", title: "Alerts", zh: "提醒", icon: "bell" },
  { id: "updates", title: "Updates", zh: "更新", icon: "refresh" },
];

export const SECTIONS = () => (UI_FEATURES?.drove ? ALL_SECTIONS : ALL_SECTIONS.filter((s) => s.id !== "drove"));

// IM channels currently exposed in Settings UI. Other gateways (wechat, qq, telegram)
// stay implemented in herdr-core and can be re-enabled here once verified.
export const IM_ENABLED_PLATFORMS = ["feishu"];

export const DROVE_BUILTIN_ROLES = ["coder", "tester", "writer", "illustrator", "reviewer", "researcher"];
export const DROVE_DEFAULT_ROLE_SUMMARIES_EN = {
  "核心功能实现、模块重构与 Bug 修复": "Core feature implementation, module refactoring, and bug fixes",
  "单元/集成测试编写、故障复现与回归验证": "Unit/integration tests, bug reproduction, and regression verification",
  "技术文档、架构说明与图表撰写": "Technical docs, architecture specs, and diagram writing",
  "架构图、流程图、时序图、SVG 矢量图与可视化配图绘制": "Architecture, flow & sequence diagrams, SVG vectors, and visual illustrations",
  "只读异构代码审查、并发安全与架构审计": "Read-only cross-model code review, concurrency safety, and architecture audits",
  "跨仓源码检索、架构摸底与日志分析": "Cross-repo code search, architecture discovery, and log analysis",
};
export const DROVE_FALLBACK_AGENTS = ["claude", "codex", "agy", "cursor", "grok", "opencode", "qoder", "qodercn", "codebuddy", "kimi", "dsh"];
export const DROVE_EFFORTS = ["low", "medium", "high", "xhigh"];
export const DROVE_ROLE_STRENGTH_PRESETS = {
  coder: [
    ["Backend Architecture", "后端架构"],
    ["Frontend UI", "前端UI"],
    ["Complex Refactor", "复杂重构"],
    ["Bugfix & Debug", "疑难排障"],
    ["Quick Fix", "快速修复"],
    ["Algorithm & Perf", "算法性能"],
    ["System & Native", "底层驱动"],
    ["Scripts & Tooling", "脚本工具"],
  ],
  tester: [
    ["Unit Tests", "单元测试"],
    ["Integration Tests", "集成测试"],
    ["E2E & UI Tests", "端到端测试"],
    ["Bug Repro", "故障复现"],
    ["Regression Check", "回归验证"],
    ["Benchmark & Perf", "性能压测"],
  ],
  writer: [
    ["Tech Docs", "技术文档"],
    ["Architecture Diagrams", "架构图解"],
    ["API Reference", "API说明"],
    ["Blog & Tutorials", "博客教程"],
    ["Changelog", "变更日志"],
  ],
  illustrator: [
    ["Architecture Diagrams", "架构图"],
    ["Flow & Sequence", "流程时序图"],
    ["SVG & Vector", "SVG矢量图"],
    ["Mermaid & D2", "Mermaid/D2"],
    ["UI & Wireframes", "原型线框图"],
    ["Data Charts", "数据图表"],
  ],
  reviewer: [
    ["Security Audit", "安全审计"],
    ["Concurrency & Locks", "并发安全"],
    ["Architecture Review", "架构把关"],
    ["Performance Review", "性能审查"],
    ["Edge Cases", "边界检查"],
  ],
  researcher: [
    ["Codebase Survey", "源码调研"],
    ["Long Context", "长上下文"],
    ["Log Analysis", "日志分析"],
    ["Tech Comparison", "方案对比"],
    ["Dependency Trace", "依赖排查"],
  ],
  default: [
    ["Complex Architecture", "复杂架构"],
    ["Frontend UI", "前端UI"],
    ["Backend API", "后端接口"],
    ["Bugfix & Debug", "疑难排障"],
    ["Quick Routine", "快速日常"],
    ["Long Context", "长上下文"],
  ],
};
export const DROVE_AGENT_ICONS = {
  agy: { path: "icons/antigravity.svg", tint: false },
  antigravity: { path: "icons/antigravity.svg", tint: false },
  claude: { path: "icons/claude.svg", tint: false },
  codex: { path: "icons/codex.svg", tint: false },
  opencode: { path: "icons/opencode.svg", tint: true },
  cursor: { path: "icons/cursor.svg", tint: true },
  "cursor-agent": { path: "icons/cursor.svg", tint: true },
  kimi: { path: "icons/kimi.svg", tint: false },
  qoder: { path: "icons/qoder.svg", tint: true },
  qodercn: { path: "icons/qoder.svg", tint: true },
  "qoder-cn": { path: "icons/qoder.svg", tint: true },
  codebuddy: { path: "icons/codebuddy.svg", tint: true },
  "codebuddy-code": { path: "icons/codebuddy.svg", tint: true },
  cbc: { path: "icons/codebuddy.svg", tint: true },
  dsh: { path: "icons/dsh-tui.svg", tint: true },
  copilot: { path: "icons/copilot.svg", tint: true },
  hermes: { path: "icons/hermes.svg", tint: true },
  pi: { path: "icons/pi.svg", tint: true },
  zcode: { path: "icons/zcode.svg", tint: true },
  trae: { path: "icons/trae.svg", tint: true },
  glm: { path: "icons/agent.svg", tint: true },
  qwen: { path: "icons/agent.svg", tint: true },
  kiro: { path: "icons/kiro.svg", tint: false },
  amp: { path: "icons/amp.svg", tint: false },
  grok: { path: "icons/grok.svg", tint: true },
  goose: { path: "icons/goose.svg", tint: true },
  crush: { path: "icons/crush.svg", tint: false },
  omp: { path: "icons/omp.svg", tint: true },
  pig: { path: "icons/pig.svg", tint: false },
  empryo: { path: "icons/empryo.svg", tint: false },
};

// Canonical catalog of all Herdr2-supported CLI & ACP agents so the Agents & ACP
// settings page always displays every supported agent with accurate CLI / ACP capabilities
// and one-click install metadata.
export const SUPPORTED_AGENTS_CATALOG = [
  {
    id: "claude",
    name: "Claude Code",
    cli: "claude",
    acpMode: "managed",
    acpCommand: "claude-agent-acp",
    install: {
      argv: ["npm", "install", "-g", "@anthropic-ai/claude-code"],
      display: "npm install -g @anthropic-ai/claude-code",
    },
  },
  {
    id: "codex",
    name: "Codex",
    cli: "codex",
    acpMode: "managed",
    acpCommand: "codex-acp",
    install: {
      argv: ["npm", "install", "-g", "@openai/codex"],
      display: "npm install -g @openai/codex",
    },
  },
  {
    id: "agy",
    name: "Antigravity",
    cli: "agy",
    acpMode: "builtin",
    acpCommand: "agy acp",
  },
  {
    id: "cursor",
    name: "Cursor",
    cli: "cursor-agent",
    acpMode: "builtin",
    acpCommand: "cursor-agent acp",
    install: {
      argv: ["sh", "-c", "curl https://cursor.com/install -fsS | bash"],
      winArgv: ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "irm 'https://cursor.com/install?win32=true' | iex"],
      display: "curl https://cursor.com/install -fsS | bash",
    },
  },
  {
    id: "grok",
    name: "Grok",
    cli: "grok",
    acpMode: "builtin",
    acpCommand: "grok agent stdio",
  },
  {
    id: "opencode",
    name: "OpenCode",
    cli: "opencode",
    acpMode: "builtin",
    acpCommand: "opencode acp",
    install: {
      argv: ["npm", "install", "-g", "opencode-ai"],
      display: "npm install -g opencode-ai",
    },
  },
  {
    id: "pi",
    name: "Pi",
    cli: "pi",
    acpMode: "managed",
    acpCommand: "pi-acp",
    install: {
      argv: ["npm", "install", "-g", "@mariozechner/pi-coding-agent"],
      display: "npm install -g @mariozechner/pi-coding-agent",
    },
  },
  {
    id: "kimi",
    name: "Kimi",
    cli: "kimi",
    acpMode: "builtin",
    acpCommand: "kimi acp",
    install: {
      argv: ["uv", "tool", "install", "kimi-cli"],
      display: "uv tool install kimi-cli",
    },
  },
  {
    id: "copilot",
    name: "GitHub Copilot",
    cli: "copilot",
    acpMode: "builtin",
    acpCommand: "copilot --acp --stdio",
    install: {
      argv: ["npm", "install", "-g", "@github/copilot"],
      display: "npm install -g @github/copilot",
    },
  },
  {
    id: "qwen",
    name: "Qwen Code",
    cli: "qwen",
    acpMode: "builtin",
    acpCommand: "qwen --acp",
    install: {
      argv: ["npm", "install", "-g", "@qwen-code/qwen-code"],
      display: "npm install -g @qwen-code/qwen-code",
    },
  },
  {
    id: "hermes",
    name: "Hermes",
    cli: "hermes",
    acpMode: "separate",
    acpCommand: "hermes-acp",
  },
  {
    id: "zcode",
    name: "ZCode",
    cli: "zcode",
    acpMode: "separate",
    acpCommand: "zcode-acp-server",
  },
  {
    id: "trae",
    name: "TRAE CLI",
    cli: "traecli",
    acpMode: "builtin",
    acpCommand: "traecli --acp",
  },
  {
    id: "glm",
    name: "GLM",
    cli: null,
    standaloneAcp: true,
    acpMode: "managed",
    acpCommand: "glm-acp-agent",
  },
  {
    id: "dsh",
    name: "DeepSeek Harness",
    cli: "dsh-tui",
    acpMode: "builtin",
    acpCommand: "dsh --profile acp",
  },
  {
    id: "qoder",
    name: "Qoder",
    cli: "qodercli",
    acpMode: "none",
  },
  {
    id: "qodercn",
    name: "Qoder CN",
    cli: "qoderclicn",
    acpMode: "builtin",
    acpCommand: "qoderclicn --acp",
    install: {
      argv: ["npm", "install", "-g", "@qodercn-ai/qoderclicn"],
      display: "npm install -g @qodercn-ai/qoderclicn",
    },
  },
  {
    id: "codebuddy",
    name: "CodeBuddy",
    cli: "codebuddy",
    acpMode: "builtin",
    acpCommand: "codebuddy --acp",
    install: {
      argv: ["npm", "install", "-g", "@tencent-ai/codebuddy-code"],
      display: "npm install -g @tencent-ai/codebuddy-code",
    },
  },
  {
    id: "kiro",
    name: "Kiro",
    cli: "kiro-cli",
    acpMode: "none",
  },
  {
    id: "amp",
    name: "Amp",
    cli: "amp",
    acpMode: "none",
    install: {
      argv: ["npm", "install", "-g", "@sourcegraph/amp"],
      display: "npm install -g @sourcegraph/amp",
    },
  },
  {
    id: "goose",
    name: "goose",
    cli: "goose",
    acpMode: "none",
  },
  {
    id: "crush",
    name: "Crush",
    cli: "crush",
    acpMode: "none",
    install: {
      argv: ["npm", "install", "-g", "@charmland/crush"],
      display: "npm install -g @charmland/crush",
    },
  },
  {
    id: "omp",
    name: "oh-my-pi",
    cli: "omp",
    acpMode: "none",
    install: {
      argv: ["npm", "install", "-g", "@oh-my-pi/pi-coding-agent"],
      display: "npm install -g @oh-my-pi/pi-coding-agent",
    },
  },
  {
    id: "pig",
    name: "PiG",
    cli: "pig",
    acpMode: "none",
  },
  {
    id: "empryo",
    name: "Empryo",
    cli: "empryo",
    acpMode: "none",
  },
];

export const LOOKS = { main: "Herdr2", terminals: "Terminals", win98: "Herdr 98" };
export const PANELS = [
  ["files", "Files", "文件", "The folder you're in as a tree, with highlighted file preview.", "以树形结构浏览当前目录，支持语法高亮只读预览。"],
  ["changes", "Changes", "变更", "Every file changed in git, its diff, and a commit box.", "查看 Git 工作区改动、逐行 diff 并直接提交。"],
  ["checkpoints", "Checkpoints", "快照", "Turn-by-turn snapshots with diff preview and session/workspace restore.", "按对话轮次查看快照时间轴、对比 diff 并一键恢复会话或工作区。"],
  ["cron", "Tasks", "任务", "Create manual or scheduled ACP and CLI agent tasks, run them by number in agents, and inspect run history.", "管理手动或定时执行的 ACP / CLI Agent 任务，支持在 Agent 中按编号编排执行并查看执行历史与归档输出。"],
];

export function resolveEnabledPanels(defaultIds) {
  const saved = shared("workspace.panels");
  if (!Array.isArray(saved)) return defaultIds;
  const out = [...saved];
  if (!shared("workspace.panels_has_checkpoints") && !out.includes("checkpoints")) {
    out.push("checkpoints");
  }
  if (!shared("workspace.panels_has_cron") && !out.includes("cron")) {
    out.push("cron");
  }
  return out;
}
export const APPEARANCES = [
  [null, "System", "跟随系统"],
  ["light", "Light", "浅色"],
  ["dark", "Dark", "深色"],
];
export const LANGUAGES = [
  ["en", "English"],
  ["zh-CN", "简体中文"],
];

// What the app uses when settings.json names no font (settings.rs).
export const DEFAULT_FONT = "JetBrains Mono";
export const DEFAULT_UI_FONT = "Geist";
export const fmtVer = (v) => (v ? `v${String(v).replace(/^v/i, "")}` : "");
export const alpha = (hex, a) => (typeof hex === "string" && /^#[0-9a-fA-F]{6}$/.test(hex) ? hex + a : null);

