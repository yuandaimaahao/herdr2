import { expect, test } from "bun:test";
import { isTellingTitle, resolveSemanticLabel } from "../defaults/mods/agents/briefing_model.js";

test("isTellingTitle rejects transient status words, bare tool names, and auto labels", () => {
  const ctx = { address: "t1", programName: "Claude Code", programKey: "claude" };
  for (const noisy of [
    "Thinking...",
    "⠋ Working...",
    "Running",
    "Loading...",
    "空闲中",
    "等待输入",
    "cargo",
    "node",
    "git",
    "Claude Code",
    "claude --dangerously-skip-permissions",
    "~/Work/herdr2",
    "user@host",
  ]) {
    expect(isTellingTitle(noisy, ctx)).toBe(false);
  }
  expect(isTellingTitle("✳ 修复左侧名称同步", ctx)).toBe(true);
  expect(isTellingTitle("Debug websocket reconnect", ctx)).toBe(true);
});

test("resolveSemanticLabel does not use transient ai_status_summary as the agent name", () => {
  const claude = { name: "Claude Code", key: "claude", agent: true };
  expect(
    resolveSemanticLabel(
      { address: "t9", title: "Thinking...", ai_status_summary: "等待用户确认方案", program: claude },
      { address: "t9", ai_status_summary: "等待用户确认方案", labels: {} },
      { name: "PowerShell", named: true },
      { terminal: "t9", title: "Thinking...", ai_status_summary: "等待用户确认方案", program: claude },
    ),
  ).toBe("Claude Code");

  expect(
    resolveSemanticLabel(
      { address: "t9", semantic_title: "修复智能体命名抖动", title: "Thinking...", ai_status_summary: "等待用户确认方案", program: claude },
      { address: "t9", semantic_title: "修复智能体命名抖动", labels: {} },
      { name: "1", named: false },
      { terminal: "t9", semantic_title: "修复智能体命名抖动", program: claude },
    ),
  ).toBe("修复智能体命名抖动");
});

import {
  AUTO_TAB_NAMES,
  cleanTitle,
  isAutoName,
  isAutoTabName,
  isStartupBoilerplate,
  sanitizeDisplayTitle,
} from "../defaults/shared/agent_naming.js";
import { resolveSubAgentLabel } from "../defaults/mods/agents/briefing_model.js";

test("shared auto names cover new CLIs and machine-prefixed auto names", () => {
  for (const name of ["gemini", "Gemini CLI", "gemini-cli", "qwen code", "qwen-code", "GitHub Copilot", "antigravity cli", "kimi-cli", "trae", "trae cli", "traex", "mastra code", "command-code", "prime", "empryo", "muse", "ollama", "codebuddy-code", "glm"]) {
    expect(AUTO_TAB_NAMES.has(name.toLowerCase())).toBe(true);
    expect(isAutoName(name, { address: "t4" })).toBe(true);
  }
  const ctx = { address: "ubuntu-p2p/t4", programName: "Claude Code", programKey: "claude" };
  for (const name of ["ubuntu-p2p/agy", "devbox/claude", "ubuntu-p2p/Claude Code", "ubuntu-p2p/t4", "ubuntu-p2p/gemini"]) {
    expect(isAutoName(name, ctx)).toBe(true);
  }
  for (const name of ["项目管理", "my-repo/work", "repo/feature", "ubuntu-p2p/custom-work"]) {
    expect(isAutoName(name, ctx)).toBe(false);
  }
  expect(isAutoTabName({ named: false, name: "whatever" })).toBe(true);
  expect(isAutoTabName({ named: true, name: "项目管理" }, ctx)).toBe(false);
});

test("startup boilerplate is rejected and program prefixes are stripped", () => {
  for (const bad of ["会话启动", "启动会话", "session start", "session started", "starting session", "Claude Code 会话启动"]) {
    expect(isStartupBoilerplate(bad)).toBe(true);
    expect(sanitizeDisplayTitle(bad, { programName: "Claude Code" })).toBe("");
  }
  expect(isStartupBoilerplate("修复登录超时")).toBe(false);
  expect(
    cleanTitle("Antigravity CLI · Android 图形渲染专题完善与规划", { programName: "Antigravity", programKey: "antigravity" }),
  ).toBe("Android 图形渲染专题完善与规划");
  expect(cleanTitle("Antigravity CLI - 修复登录", { programName: "Antigravity" })).toBe("修复登录");
  expect(sanitizeDisplayTitle("Antigravity CLI · 修复登录", { programName: "Antigravity" })).toBe("修复登录");
});

test("pair.display no longer shadows semantic_title or report titles", () => {
  const codex = { name: "Codex", key: "codex", agent: true };
  expect(
    resolveSemanticLabel(
      { address: "a15", acp: true, status: "working", semantic_title: "排查内存泄漏", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex" } },
      { address: "a15", labels: { "pair.display": "codex · gpt-5.3-codex" }, semantic_title: "排查内存泄漏" },
      { name: "1", named: false },
      null,
    ),
  ).toBe("排查内存泄漏");
  expect(
    resolveSemanticLabel(
      { address: "t7", title: "", program: codex, report: { title: "Antigravity CLI · 图形渲染专题" } },
      { address: "t7", title: "", report: { title: "Antigravity CLI · 图形渲染专题" }, labels: {} },
      { name: "1", named: false },
      { terminal: "t7", title: "", program: codex, report: { title: "Antigravity CLI · 图形渲染专题" } },
    ),
  ).toBe("图形渲染专题");
  expect(
    resolveSubAgentLabel(
      { address: "a16", acp: true, status: "idle", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex" } },
      null,
    ),
  ).toBe("codex · gpt-5.3-codex");
  expect(
    resolveSubAgentLabel(
      { address: "a17", acp: true, status: "working", semantic_title: "Claude Code 会话启动", program: codex, labels: {} },
      { terminal: "a17", acp: true, title: "✳ 修复热更新同步问题", program: codex },
    ),
  ).toBe("修复热更新同步问题");
  expect(
    resolveSubAgentLabel(
      { address: "t18", status: "working", program: codex, labels: {}, report: { title: "优化 Pair 成本模型" } },
      { terminal: "t18", program: codex },
    ),
  ).toBe("优化 Pair 成本模型");
});

test("sub-agent labels prefer task titles over static pair.display for CLI and ACP workers", () => {
  const codex = { name: "Codex", key: "codex", agent: true };
  // ACP sub-agent with a live telling title and no semantic_title: the live title wins over pair.display.
  expect(
    resolveSubAgentLabel(
      { address: "a20", acp: true, status: "working", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex" } },
      { terminal: "a20", acp: true, title: "重构 Pair 成本模型", program: codex },
    ),
  ).toBe("重构 Pair 成本模型");
  // Semantic title still outranks the live title, and pair.display remains the idle fallback.
  expect(
    resolveSubAgentLabel(
      { address: "a21", acp: true, status: "idle", semantic_title: "合并 bug 分支", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex" } },
      { terminal: "a21", acp: true, title: "codex · gpt-5.3-codex", program: codex },
    ),
  ).toBe("合并 bug 分支");
  expect(
    resolveSubAgentLabel(
      { address: "a22", acp: true, status: "idle", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex" } },
      null,
    ),
  ).toBe("codex · gpt-5.3-codex");
  // Explicit user custom name still wins over everything.
  expect(
    resolveSubAgentLabel(
      { address: "a23", acp: true, semantic_title: "合并 bug 分支", program: codex, labels: { "pair.display": "codex · gpt-5.3-codex", "herdr.name": "我的副手" } },
      null,
    ),
  ).toBe("我的副手");
});
