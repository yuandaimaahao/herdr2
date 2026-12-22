import { test, expect } from "bun:test";
import { element, textOf, loadSpaceHeaders } from "./test_harness.ts";
import { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge } from "../defaults/mods/agents/worktree_tree.js";

const themeStub = () => new Proxy({}, { get: () => "#000000" });

test("agents temp worktree header shows worktree name as title, sub-agent as secondary label, and full tooltip", async () => {
  const headers = await loadSpaceHeaders(
    { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge },
    () => {},
    () => {},
  );
  const t = themeStub();
  const tr = (_en: string, zh: string) => zh;
  const folded = new Set<string>();
  const baseWt = {
    id: "wt-temp:/state/herdr2/default/pair/worktrees/herdr2-wt-sub",
    spaceId: null,
    parentSpaceId: "sp-main",
    label: "herdr2/task/dp_1",
    worktreeName: "herdr2/task/dp_1",
    mainName: "herdr2",
    mainAgentName: "Main CLI",
    mainFolder: "/repo/herdr2",
    worktreeFolder: "/state/herdr2/default/pair/worktrees/herdr2-wt-sub",
    branch: "herdr2/task/dp_1",
    isTempWorktree: true,
    category: "temp",
    subAgentName: "Codex (a_sub)",
    hasLiveSub: true,
    subAgents: [{ address: "a_sub", displayName: "Codex", live: true }],
    members: [],
  };
  const live = headers.renderWorktreeSubHeader(baseWt, {
    t, tr, folded, rankOfStatus: { working: 3, idle: 1 },
    renderStatus: () => element(),
    onMerge: () => {},
    onRemove: () => {},
    onClose: () => {},
    onNotify: () => {},
  }).node;
  const liveText = textOf(live);
  expect(liveText).toContain("herdr2/task/dp_1");
  expect(liveText).toContain("Pair · Codex (a_sub)");
  expect(liveText).toContain("临时");
  expect(liveText).not.toContain("Main CLI");
  expect(live.tooltip).toContain("herdr2/task/dp_1");
  expect(live.tooltip).toContain("/state/herdr2/default/pair/worktrees/herdr2-wt-sub");
  expect(live.tooltip).toContain("Codex (a_sub)");
  expect(live.tooltip).toContain("Main CLI");

  const offline = headers.renderWorktreeSubHeader({ ...baseWt, hasLiveSub: false, subAgents: [] }, {
    t, tr, folded, rankOfStatus: { working: 3, idle: 1 },
    renderStatus: () => element(),
    onMerge: () => {},
    onRemove: () => {},
    onClose: () => {},
    onNotify: () => {},
  }).node;
  const offlineText = textOf(offline);
  expect(offlineText).toContain("herdr2/task/dp_1");
  expect(offlineText).toContain("临时");
  expect(offlineText).not.toContain("Pair ·");
  expect(offline.tooltip).toContain("Codex (a_sub)");
});
