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
