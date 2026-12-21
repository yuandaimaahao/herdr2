import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { mkdtempSync, mkdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isManagedWorkerWorktreePath as realIsManagedWorkerWorktreePath, managedWorkerSpaces as realManagedWorkerSpaces, place as realPlace, where as realWhere, base as realBase } from "../defaults/mods/spaces/list_model.js";
import { mergeWorktreeRows as realMergeWorktreeRows, parseWorktreeListPorcelain as realParseWorktreeListPorcelain, probeMergeStatus as realProbeMergeStatus } from "../defaults/mods/spaces/worktree_discovery.js";
import { openDiscoveredWorktreeClose as realOpenDiscoveredWorktreeClose } from "../defaults/mods/spaces/close_helper.js";
import {
  buildAndPublishDiscoveredWorktrees as realBuildAndPublishDiscoveredWorktrees,
  focusTempWorktree as realFocusTempWorktree,
  refreshPairWorktreesCache as realRefreshPairWorktreesCache,
  renderWorktreeCategoryRow as realRenderWorktreeCategoryRow,
  tempWorktreeSubLabel as realTempWorktreeSubLabel,
  formatTempWorktreeTooltip as realFormatTempWorktreeTooltip,
} from "../defaults/mods/spaces/temp_worktrees.js";
import {
  buildGroupedSpaceTree,
  worktreeMetaForAgent,
  buildWorktreeMergeOverlaySpec,
  buildWorktreeCloseOverlaySpec,
  buildWorktreeRemoveOverlaySpec,
  buildWorktreeBatchMergeOverlaySpec,
  formatWorktreeMergeStatus,
  summarizeGroupWorktreeMerge,
} from "../defaults/mods/agents/worktree_tree.js";
import {
  availablePresets,
  catalogForPreset,
  resolveEffectiveModel,
  resolveMainWorkspaceAgents,
  resolveWorktreeAgents,
  buildWorktreeMergePrompt,
  buildNewAgentTabArgs,
} from "../defaults/mods/worktree/merge_model.js";
import {
  resolveSemanticLabel,
  resolveSubAgentLabel,
  buildHoverTooltip,
  buildLocalFallbackBriefing,
  mergeBriefingSnapshots,
  summarizeBriefingButtonState,
  isAutoCustomName,
  isTellingTitle,
} from "../defaults/mods/agents/briefing_model.js";
import {
  DEFAULT_ACP_ALIAS,
  filterCatalogModels,
  normalizeCatalogMap,
  extractLiveAcpCatalog,
  mergeAgentCatalogs,
  needsCatalogFullProbe,
} from "@herdr/shared/agent_catalog.js";
import { element, findById, textOf, loadStrippedMod, loadSpaceHeaders, makeStrictCx } from "./test_harness.ts";

const { renderMergeSummaryCard, renderMergeCleanupToggle } = await loadStrippedMod(
  "../defaults/mods/worktree/merge_summary_ui.js",
  ["div", "svg", "v_flex", "h_flex"],
  [element, element, element, element],
  ["renderMergeSummaryCard", "renderMergeCleanupToggle"],
);
const mergeHelpersMod = await loadStrippedMod(
  "../defaults/mods/worktree/merge_helpers.js",
  ["exec"],
  [async () => ({ code: 0, stdout: "", stderr: "" })],
  ["withAlpha", "runGit", "statusBadgeMeta", "mergeCleanupAgentsList"],
);

const { formatModelCountBadge, renderModelDropdownPanel } = await loadStrippedMod(
  "../defaults/shared/model_picker.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "filterCatalogModels"],
  [element, element, element, element, { new: () => element() }, filterCatalogModels],
  ["formatModelCountBadge", "renderModelDropdownPanel"],
);

const agentsSource = (await readFile(new URL("../defaults/mods/agents/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "")
  .replace("export default class Agents", "class Agents");

const pairHelperSource = (await readFile(new URL("../defaults/mods/agents/pair_helpers.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "")
  .replace(/^export /gm, "");

const mergeDialogSource = (await readFile(new URL("../defaults/mods/worktree/merge_dialog.js", import.meta.url), "utf8"))
  .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "")
  .replace("export class WorktreeMergeController", "class WorktreeMergeController");

const pairHelpers = new Function("run", "h2", "exec", "notify", "openOverlay", "settings", `${pairHelperSource}; return { qualifyPeerAddr, isPairChild, lineageBadgeInfo, synthesizePairPendingKids, openPairDialogFor, launchPendingPairSub, launchPendingPairReviewer };`)(
  () => {},
  async () => ({ code: 0, stdout: "" }),
  undefined,
  () => {},
  () => {},
  () => ({ language: "zh-CN" }),
);

test("buildGroupedSpaceTree mounts linked child worktrees under their parent main workspace", () => {
  const allSpaces = [
    { id: "sp-main", name: "herdr2", folder: "/home/u/Project/herdr2", machine: null },
    { id: "sp-wt1", name: "fix-bug", folder: "/home/u/.herdr/worktrees/herdr2/fix-bug", machine: null, branch: "fix-bug" },
    { id: "sp-wt2", name: "feat-ui", folder: "/home/u/.herdr/worktrees/herdr2/feat-ui", machine: null, branch: "feat-ui" },
    { id: "sp-other", name: "openskydive-android", folder: "/home/u/Work/KnowBase/AI2D/openskydive-android", machine: null },
  ];
  const spaceById = new Map(allSpaces.map((s) => [s.id, s]));
  const spaceWorktrees = {
    "sp-main": { repo: "[null,\"/home/u/Project/herdr2/.git\"]", linked: false, parentSpaceId: null, mainFolder: "/home/u/Project/herdr2", mainName: "herdr2", worktreeFolder: "/home/u/Project/herdr2", branch: "main", machine: null },
    "sp-wt1": { repo: "[null,\"/home/u/Project/herdr2/.git\"]", linked: true, parentSpaceId: "sp-main", mainFolder: "/home/u/Project/herdr2", mainName: "herdr2", worktreeFolder: "/home/u/.herdr/worktrees/herdr2/fix-bug", branch: "fix-bug", machine: null },
    "sp-wt2": { repo: "[null,\"/home/u/Project/herdr2/.git\"]", linked: true, parentSpaceId: "sp-main", mainFolder: "/home/u/Project/herdr2", mainName: "herdr2", worktreeFolder: "/home/u/.herdr/worktrees/herdr2/feat-ui", branch: "feat-ui", machine: null },
  };
  const rest = [
    { address: "t1", space: "sp-main", space_name: "herdr2", status: "idle" },
    { address: "t2", space: "sp-wt1", space_name: "fix-bug", status: "working" },
    { address: "t3", space: "sp-wt2", space_name: "feat-ui", status: "done" },
    { address: "t4", space: "sp-other", space_name: "openskydive-android", status: "idle" },
  ];

  const { groups, orderedAgents } = buildGroupedSpaceTree({
    rest,
    allSpaces,
    spaceById,
    allByAddr: new Map(),
    spaceWorktrees,
    hasRemote: false,
    machineOf: () => null,
    orderComparator: () => () => 0,
  });

  expect(groups.map((g) => g.id)).toEqual(["sp-sp-main", "sp-sp-other"]);
  expect(groups[0].members.map((a) => a.address)).toEqual(["t1"]);
  expect(groups[0].worktrees.map((wt) => wt.spaceId)).toEqual(["sp-wt1", "sp-wt2"]);
  expect(groups[0].worktrees[0].members.map((a) => a.address)).toEqual(["t2"]);
  expect(groups[0].worktrees[1].members.map((a) => a.address)).toEqual(["t3"]);
  expect(orderedAgents.map((a) => a.address)).toEqual(["t1", "t2", "t3", "t4"]);
});

test("buildGroupedSpaceTree still shows parent main workspace header when only child worktree has agents", () => {
  const allSpaces = [
    { id: "sp-main", name: "herdr2", folder: "/home/u/Project/herdr2", machine: null },
    { id: "sp-wt1", name: "工作区显示错误bug处理", folder: "/home/u/.herdr/worktrees/herdr2/工作区显示错误bug处理", machine: null },
  ];
  const spaceById = new Map(allSpaces.map((s) => [s.id, s]));
  const spaceWorktrees = {
    "sp-wt1": {
      repo: "[null,\"/home/u/Project/herdr2/.git\"]",
      linked: true,
      parentSpaceId: "sp-main",
      mainFolder: "/home/u/Project/herdr2",
      mainName: "herdr2",
      worktreeFolder: "/home/u/.herdr/worktrees/herdr2/工作区显示错误bug处理",
      branch: "工作区显示错误bug处理",
      machine: null,
    },
  };
  const { groups, orderedAgents } = buildGroupedSpaceTree({
    rest: [{ address: "t7h", space: "sp-wt1", space_name: "工作区显示错误bug处理", status: "working" }],
    allSpaces,
    spaceById,
    allByAddr: new Map(),
    spaceWorktrees,
    hasRemote: false,
    machineOf: () => null,
    orderComparator: () => () => 0,
  });

  expect(groups).toHaveLength(1);
  expect(groups[0].id).toBe("sp-sp-main");
  expect(groups[0].label).toBe("herdr2");
  expect(groups[0].members).toEqual([]);
  expect(groups[0].worktrees).toHaveLength(1);
  expect(groups[0].worktrees[0].label).toBe("工作区显示错误bug处理");
  expect(orderedAgents.map((a) => a.address)).toEqual(["t7h"]);
});

test("agents sidebar nests child worktree under main workspace and opens merge dialog on click", async () => {
  const claude = { key: "claude", name: "Claude Code", agent: true };
  const overlays: any[] = [];
  const allSpaces = [
    { id: "sp-main", name: "herdr2", folder: "/home/u/Project/herdr2", machine: null, tabs: [{ id: "tb1", name: "1", named: false }] },
    { id: "sp-wt1", name: "feat-wt", folder: "/home/u/.herdr/worktrees/herdr2/feat-wt", machine: null, branch: "feat-wt", tabs: [{ id: "tb2", name: "1", named: false }] },
  ];
  const sharedMap: Record<string, unknown> = {
    "agents.sort": "grouped",
    "space.worktrees": {
      "sp-wt1": {
        repo: "[null,\"/home/u/Project/herdr2/.git\"]",
        linked: true,
        parentSpaceId: "sp-main",
        mainFolder: "/home/u/Project/herdr2",
        mainName: "herdr2",
        worktreeFolder: "/home/u/.herdr/worktrees/herdr2/feat-wt",
        branch: "feat-wt",
        machine: null,
        mergeStatus: { state: "unmerged", dirtyCount: 1, unmergedCommits: 2, parentBranch: "main" },
      },
    },
  };
  const globals: Record<string, unknown> = {
    View: class {},
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    props: () => ({}),
    run() {},
    resolveSemanticLabel,
    resolveSubAgentLabel,
    buildHoverTooltip,
    buildLocalFallbackBriefing,
    mergeBriefingSnapshots,
    summarizeBriefingButtonState,
    isAutoCustomName,
    isTellingTitle,
    buildGroupedSpaceTree,
    worktreeMetaForAgent,
    buildWorktreeMergeOverlaySpec,
    buildWorktreeCloseOverlaySpec,
    buildWorktreeRemoveOverlaySpec,
    buildWorktreeBatchMergeOverlaySpec,
    ...(await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge }, () => {}, (spec: any) => { overlays.push(spec); return "ov-1"; })),
    ...pairHelpers,
    checking: () => true,
    agents: () => [
      { address: "t1", pane: "p1", tab: "tb1", space: "sp-main", space_name: "herdr2", program: claude, title: "Main", status: "idle", seq: 1 },
      { address: "t2", pane: "p2", tab: "tb2", space: "sp-wt1", space_name: "feat-wt", program: claude, title: "Child", status: "working", seq: 2 },
    ],
    terminals: () => [
      { address: "t1", state: "live", status: "idle", program: claude, labels: {} },
      { address: "t2", state: "live", status: "working", program: claude, labels: {}, lineage: { worktree_path: "/home/u/.herdr/worktrees/herdr2/feat-wt", worktree_origin: "/home/u/Project/herdr2" } },
    ],
    panes: () => [
      { pane: "p1", tab: "tb1", terminal: "t1", program: claude },
      { pane: "p2", tab: "tb2", terminal: "t2", program: claude },
    ],
    focused: () => ({ space: "sp-main", tab: "tb1", pane: "p1", terminal: "t1" }),
    spaces: () => allSpaces,
    machines: () => [],
    settings: () => ({ language: "zh-CN" }),
    layout: () => ({ id: "sidebar", size: { px: 268 } }),
    shared: (k: string) => sharedMap[k] ?? null,
    setShared(k: string, v: unknown) { sharedMap[k] = v; },
    setAgentOrder() {},
    openOverlay: (spec: any) => { overlays.push(spec); return "ov-1"; },
    closeOverlay() {},
    notify() {},
    h2: async () => ({ code: 0, stdout: "{}" }),
    keys: () => [],
    window: () => ({ platform: "linux" }),
    theme: () => ({ blocked: "#f59e0b", done: "#22c55e", working: "#3b82f6", dim: "#777", muted: "#888", foreground: "#fff", hover: "#222", selected: "#333", raised: "#1a1a1a", border: "#444", chrome: "#111", input: "#555", accent: "#3b82f6", popover: "#101010" }),
    div: element,
    v_flex: element,
    h_flex: element,
    svg: element,
    image: element,
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    Input: { new: () => element() },
    Popup: { new: () => element() },
  };
  const Agents = new Function(...Object.keys(globals), `${agentsSource}; return Agents;`)(...Object.values(globals));
  const view = new Agents();
  view.init({}, { timer: { every() {} } });
  const root = view.render({}).node;

  const wtContainer = findById(root, "wt-children-sp-sp-main");
  expect(wtContainer).not.toBeNull();
  const wtHeader = findById(wtContainer, "sp-sp-wt1");
  expect(wtHeader).not.toBeNull();
  const statusBadge = findById(wtHeader, "wt-status-sp-wt1");
  expect(statusBadge).not.toBeNull();
  expect(textOf(statusBadge)).toContain("未合入 +2*");
  const mergeBtn = findById(wtHeader, "wt-merge-sp-wt1");
  expect(mergeBtn).not.toBeNull();
  expect(textOf(mergeBtn)).toContain("合入");

  let stopped = false;
  mergeBtn.click({}, { stop_propagation() { stopped = true; }, notify() {} });
  expect(stopped).toBe(true);
  expect(overlays).toHaveLength(1);
  expect(overlays[0].mod).toBe("worktree");
  expect(overlays[0].props.action).toBe("merge");
  expect(overlays[0].props.mainSpaceId).toBe("sp-main");
  expect(overlays[0].props.worktreeSpaceId).toBe("sp-wt1");
  expect(overlays[0].props.worktreeBranch).toBe("feat-wt");
  // Clicking Merge must not fold the worktree group.
  expect(view.folded.has("sp-sp-wt1")).toBe(false);

  // An agent nested in a child worktree sub-group drops the redundant WT pill…
  expect(findById(root, "ag-wt-t2")).toBeNull();
  // …while the same agent keeps it in priority mode, outside the worktree context.
  sharedMap["agents.sort"] = "priority";
  const prioTree = view.render({}).node;
  expect(findById(prioTree, "ag-wt-t2")).not.toBeNull();
  expect(textOf(findById(prioTree, "ag-wt-t2"))).toContain("WT");
  sharedMap["agents.sort"] = "grouped";
});

test("grouped is the default sort; bare tab numbers pair with the program; header close is hover-only", async () => {
  const claude = { key: "claude", name: "Claude Code", agent: true };
  const sharedMap: Record<string, unknown> = {};
  const globals: Record<string, unknown> = {
    View: class {},
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    props: () => ({}),
    run() {},
    resolveSemanticLabel,
    resolveSubAgentLabel,
    buildHoverTooltip,
    buildLocalFallbackBriefing,
    mergeBriefingSnapshots,
    summarizeBriefingButtonState,
    isAutoCustomName,
    isTellingTitle,
    buildGroupedSpaceTree,
    worktreeMetaForAgent,
    buildWorktreeMergeOverlaySpec,
    buildWorktreeCloseOverlaySpec,
    buildWorktreeRemoveOverlaySpec,
    buildWorktreeBatchMergeOverlaySpec,
    ...(await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge }, () => {}, () => {})),
    ...pairHelpers,
    checking: () => true,
    agents: () => [
      { address: "t1", pane: "p1", tab: "tb1", space: "sp-main", space_name: "herdr2", program: claude, title: "t1", status: "idle", seq: 1 },
      { address: "t2", pane: "p2", tab: "tb2", space: "sp-main", space_name: "herdr2", program: claude, title: "t2", status: "idle", seq: 2 },
      { address: "t3", pane: "p3", tab: "tb3", space: "sp-two", space_name: "Docs", program: claude, title: "t3", status: "working", seq: 3 },
    ],
    terminals: () => [
      { address: "t1", state: "live", status: "idle", program: claude, labels: {} },
      { address: "t2", state: "live", status: "idle", program: claude, labels: {} },
      { address: "t3", state: "live", status: "working", program: claude, labels: {} },
    ],
    panes: () => [
      { pane: "p1", tab: "tb1", terminal: "t1", program: claude },
      { pane: "p2", tab: "tb2", terminal: "t2", program: claude },
      { pane: "p3", tab: "tb3", terminal: "t3", program: claude },
    ],
    focused: () => ({ space: "sp-main", tab: "tb1", pane: "p1", terminal: "t1" }),
    spaces: () => [
      { id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null, tabs: [{ id: "tb1", name: "1", named: false }, { id: "tb2", name: "2", named: false }] },
      { id: "sp-two", name: "Docs", folder: "/repo/docs", machine: null, tabs: [{ id: "tb3", name: "1", named: false }] },
    ],
    // A remote machine is configured, but every active agent is local.
    machines: () => [{ name: null, layout: "ready" }, { name: "cloud", layout: "ready" }],
    settings: () => ({ language: "zh-CN" }),
    layout: () => ({ id: "sidebar", size: { px: 268 } }),
    shared: (k: string) => sharedMap[k] ?? null,
    setShared(k: string, v: unknown) { sharedMap[k] = v; },
    setAgentOrder() {},
    openOverlay: () => "ov-1",
    closeOverlay() {},
    notify() {},
    h2: async () => ({ code: 0, stdout: "{}" }),
    keys: () => [],
    window: () => ({ platform: "linux" }),
    theme: () => ({ blocked: "#f59e0b", done: "#22c55e", working: "#3b82f6", dim: "#777", muted: "#888", foreground: "#fff", hover: "#222", selected: "#333", raised: "#1a1a1a", border: "#444", chrome: "#111", input: "#555", accent: "#3b82f6", popover: "#101010" }),
    div: element,
    v_flex: element,
    h_flex: element,
    svg: element,
    image: element,
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    Input: { new: () => element() },
    Popup: { new: () => element() },
  };
  const Agents = new Function(...Object.keys(globals), `${agentsSource}; return Agents;`)(...Object.values(globals));
  const view = new Agents();
  view.init({}, { timer: { every() {} } });
  const collectIds = (n: any, prefix: string, out: string[] = []): string[] => {
    if (typeof n?.id === "string" && n.id.startsWith(prefix)) out.push(n.id);
    for (const c of n?.children ?? []) collectIds(c, prefix, out);
    return out;
  };

  // No stored sort: grouped renders by default, with no priority sections and
  // no device wrapper despite the configured (but agent-less) remote machine.
  const root = view.render({}).node;
  expect(findById(root, "sp-sp-main")).not.toBeNull();
  expect(findById(root, "sp-sp-two")).not.toBeNull();
  expect(collectIds(root, "sec-")).toEqual([]);
  expect(collectIds(root, "dev-section-")).toEqual([]);

  // Two unnamed tabs in one workspace read "Program · N"; a lone one keeps the program name.
  expect(textOf(findById(root, "ag-t1"))).toContain("Claude Code · 1");
  expect(textOf(findById(root, "ag-t2"))).toContain("Claude Code · 2");
  expect(textOf(findById(root, "ag-t3"))).toContain("Claude Code");
  expect(textOf(findById(root, "ag-t3"))).not.toContain("Claude Code · 1");

  // Workspace close × only renders while the pointer is on the header.
  // hoveredGroup tracks the header key (spaceId || id), not the group id.
  expect(findById(root, "close-space-sp-main")).toBeNull();
  view.hoveredGroup = "sp-main";
  expect(findById(view.render({}).node, "close-space-sp-main")).not.toBeNull();
  view.hoveredGroup = null;

  // An explicit priority sort still switches the layout to urgency sections.
  sharedMap["agents.sort"] = "priority";
  const prioRoot = view.render({}).node;
  expect(collectIds(prioRoot, "sec-").length).toBeGreaterThan(0);
  expect(findById(prioRoot, "sp-sp-main")).toBeNull();
});

test("workspace Merge all needs two or more child worktrees", async () => {
  const headers = await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge });
  const wt = (id: string) => ({ id, spaceId: id, label: id, mainName: "Main", mergeStatus: null, members: [{ status: "idle" }] });
  const group = (worktrees: unknown[]) => ({
    id: "sp-s1",
    spaceId: "s1",
    machine: null,
    label: "Main",
    status: null,
    members: [{ status: "idle" }],
    worktrees,
  });
  const base = {
    t: {},
    tr: (en: string) => en,
    byPriority: false,
    folded: new Set<string>(),
    rankOfStatus: { idle: 1, working: 2 },
    spaceColors: {},
    spaceMarks: {},
    allMembers: [{ status: "idle" }],
    renderStatus: () => element(),
    onMergeAll: () => {},
    onNotify: () => {},
  };
  expect(findById(headers.renderSpaceGroupHeader(group([wt("w1")]), false, base).node, "wt-merge-all-s1")).toBeNull();
  expect(findById(headers.renderSpaceGroupHeader(group([wt("w1"), wt("w2")]), false, base).node, "wt-merge-all-s1")).not.toBeNull();
});

test("priority section headers keep semantic status colors; workspace headers stay high contrast", async () => {
  const headers = await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge });
  const t = { foreground: "#fff", muted: "#888", dim: "#777", blocked: "#f59e0b" };
  const base = {
    t,
    tr: (en: string) => en,
    folded: new Set<string>(),
    rankOfStatus: { idle: 1, working: 2, blocked: 4 },
    spaceColors: {},
    spaceMarks: {},
    renderStatus: () => element(),
    onMergeAll: () => {},
    onNotify: () => {},
  };
  const ownText = (n: any): string => (Array.isArray(n?.children) ? n.children.filter((c: any) => typeof c === "string").join("") : "");
  const labelOf = (n: any, text: string): any => {
    if (ownText(n) === text) return n;
    for (const c of n?.children ?? []) {
      const hit = labelOf(c, text);
      if (hit) return hit;
    }
    return null;
  };
  // A priority urgency section keeps its semantic status color…
  const section = headers.renderSpaceGroupHeader(
    { id: "sec-4", spaceId: null, machine: null, label: "Needs you", status: "blocked", members: [{ status: "blocked" }], worktrees: [] },
    false,
    { ...base, byPriority: true, allMembers: [{ status: "blocked" }] },
  ).node;
  expect(labelOf(section, "Needs you")?.color).toBe(t.blocked);

  // …while workspace headers read foreground when open and muted once folded.
  const wsLabel = (folded: Set<string>) => headers.renderSpaceGroupHeader(
    { id: "sp-s1", spaceId: "s1", machine: null, label: "Proj", status: null, members: [{ status: "idle" }], worktrees: [] },
    false,
    { ...base, byPriority: false, folded, allMembers: [{ status: "idle" }] },
  ).node;
  expect(labelOf(wsLabel(new Set()), "Proj")?.color).toBe(t.foreground);
  expect(labelOf(wsLabel(new Set(["sp-s1"])), "Proj")?.color).toBe(t.muted);
});

test("formatWorktreeMergeStatus covers merged, unmerged commits, uncommitted dirty, and unknown states", () => {
  const zh = (_en: string, z: string) => z;
  const en = (e: string) => e;

  expect(formatWorktreeMergeStatus(null, zh)).toBeNull();
  expect(formatWorktreeMergeStatus({ state: "unknown" }, zh)).toBeNull();

  const mergedZh = formatWorktreeMergeStatus({ state: "merged", dirtyCount: 0, unmergedCommits: 0, parentBranch: "main" }, zh);
  expect(mergedZh?.needsMerge).toBe(false);
  expect(mergedZh?.badge).toBe("已合入");
  expect(mergedZh?.tooltip).toContain("main");

  const commitsOnly = formatWorktreeMergeStatus({ state: "unmerged", dirtyCount: 0, unmergedCommits: 3, parentBranch: "main" }, zh);
  expect(commitsOnly?.needsMerge).toBe(true);
  expect(commitsOnly?.badge).toBe("未合入 +3");
  expect(commitsOnly?.tooltip).toContain("3 个提交");

  const dirtyOnly = formatWorktreeMergeStatus({ state: "unmerged", dirtyCount: 2, unmergedCommits: 0, parentBranch: "main" }, zh);
  expect(dirtyOnly?.needsMerge).toBe(true);
  expect(dirtyOnly?.badge).toBe("未合入*");
  expect(dirtyOnly?.tooltip).toContain("2 处未提交改动");

  const bothEn = formatWorktreeMergeStatus({ state: "unmerged", dirtyCount: 1, unmergedCommits: 2, parentBranch: "main" }, en);
  expect(bothEn?.needsMerge).toBe(true);
  expect(bothEn?.badge).toBe("Unmerged +2*");
  expect(bothEn?.tooltip).toContain("2 unmerged commit(s)");
  expect(bothEn?.tooltip).toContain("1 uncommitted change(s)");
});

test("resolveMainWorkspaceAgents filters only main-workspace live primary agents", () => {
  const claude = { key: "claude", name: "Claude Code", agent: true };
  const list = resolveMainWorkspaceAgents({
    mainSpaceId: "sp-main",
    mainFolder: "/home/u/Project/herdr2",
    worktreeFolder: "/home/u/.herdr/worktrees/herdr2/feat-wt",
    worktreeSpaceId: "sp-wt",
    machine: null,
    spacesList: [
      { id: "sp-main", name: "herdr2", folder: "/home/u/Project/herdr2", machine: null },
      { id: "sp-wt", name: "feat-wt", folder: "/home/u/.herdr/worktrees/herdr2/feat-wt", machine: null },
    ],
    agentsList: [
      { address: "t1", space: "sp-main", status: "working", title: "Main Working", program: claude },
      { address: "a2", space: "sp-main", acp: true, status: "idle", title: "Main Idle", program: claude },
      { address: "t3", space: "sp-wt", status: "idle", title: "Child WT Agent", program: claude },
      { address: "a4", space: "sp-main", acp: true, status: "idle", title: "Pair Sub", program: claude },
      { address: "a5", space: "sp-main", acp: true, status: "idle", title: "Trashed", program: claude },
    ],
    terminalsList: [
      { address: "t1", state: "live", cwd: "/home/u/Project/herdr2", labels: {} },
      { address: "a2", state: "live", acp: true, cwd: "/home/u/Project/herdr2", labels: {} },
      { address: "t3", state: "live", cwd: "/home/u/.herdr/worktrees/herdr2/feat-wt", labels: {} },
      { address: "a4", state: "live", acp: true, cwd: "/home/u/Project/herdr2", labels: { "pair.role": "sub" } },
      { address: "a5", state: "live", acp: true, cwd: "/home/u/Project/herdr2", labels: { "herdr.trashed": "1" } },
    ],
    panesList: [],
  });

  expect(list.map((a) => a.address)).toEqual(["a2", "t1"]);
  expect(list[0].kind).toBe("acp");
  expect(list[1].kind).toBe("cli");
});

test("buildNewAgentTabArgs forces worktree=off and resolves agy model+effort suffix", () => {
  const catalog = {
    agy: {
      installed: true,
      rawModels: ["gemini-4-neon-low", "gemini-4-neon-high"],
      models: ["gemini-4-neon-low", "gemini-4-neon-high"],
      defaultModel: "gemini-4-neon-high",
      efforts: ["low", "high"],
      defaultEffort: "high",
      modelEfforts: { "gemini-4-neon": ["low", "high"] },
    },
  };
  const cat = catalogForPreset(catalog, "agy", "gemini-4-neon");
  expect(cat.models).toEqual(["gemini-4-neon"]);
  expect(cat.efforts).toEqual(["low", "high"]);
  expect(resolveEffectiveModel(catalog, "agy", "gemini-4-neon", "low")).toBe("gemini-4-neon-low");

  const prompt = buildWorktreeMergePrompt({
    worktreeBranch: "feat-wt",
    worktreeFolder: "/home/u/.herdr/worktrees/herdr2/feat-wt",
    mainFolder: "/home/u/Project/herdr2",
    mainBranch: "main",
    cleanupAfterMerge: false,
    extraNote: "Run bun test after merge",
    isZh: true,
  });
  expect(prompt).toContain("feat-wt");
  expect(prompt).toContain("/home/u/.herdr/worktrees/herdr2/feat-wt");
  expect(prompt).toContain("保留该子 Worktree 目录、原分支及对应智能体");
  expect(prompt).toContain("Run bun test after merge");

  const built = buildNewAgentTabArgs({
    mainSpaceId: "sp-main",
    mainFolder: "/home/u/Project/herdr2",
    preset: { key: "agy", rawKey: "antigravity", label: "Antigravity", run: ["agy"] },
    runtimeMode: "acp",
    agentCatalog: catalog,
    model: "gemini-4-neon",
    effort: "low",
    prompt,
    worktreeBranch: "feat-wt",
    isZh: true,
  });
  expect(built?.args).toEqual({
    acp: true,
    agent: "agy",
    name: "合入: feat-wt",
    worktree: "off",
    focus: true,
    space: "sp-main",
    folder: "/home/u/Project/herdr2",
    task: prompt,
    model: "gemini-4-neon-low",
    effort: "low",
  });
});

test("WorktreeMergeController launches new agent in main workspace or sends to existing main agent", async () => {
  const ran: Array<[string, any]> = [];
  const h2Calls: string[][] = [];
  const notifications: any[] = [];
  let closedCount = 0;

  const sharedStore: Record<string, unknown> = {
    "new-menu.agents": {
      "": [
        { key: "claude", name: "Claude Code", run: ["claude"], installed: true },
        { key: "codex", name: "Codex", run: ["codex"], installed: true },
      ],
    },
    "handoff.agentCatalogByMachine": {
      "": {
        claude: {
          installed: true,
          rawModels: ["claude-sonnet-4-6", "claude-opus-4-6"],
          models: ["claude-sonnet-4-6", "claude-opus-4-6"],
          defaultModel: "claude-sonnet-4-6",
          efforts: ["low", "medium", "high"],
          defaultEffort: "medium",
          modelEfforts: {},
        },
      },
    },
  };

  const makeInput = (initial = "") => {
    let val = initial;
    return {
      on() {},
      focus() {},
      set_auto_grow() {},
      value: () => val,
      set_value(next: string) { val = next; },
    };
  };

  const globals: Record<string, unknown> = {
    div: element,
    svg: element,
    image: element,
    v_flex: element,
    h_flex: element,
    InputState: { new: (o?: any) => makeInput(o?.value ?? "") },
    TextareaState: { new: (o?: any) => makeInput(o?.value ?? "") },
    Textarea: { new: () => element() },
    run: (cmd: string, args: any) => { ran.push([cmd, args]); },
    exec: async () => ({ code: 0, stdout: "", stderr: "" }),
    h2: async (args: string[]) => { h2Calls.push(args); return { code: 0, stdout: "{}" }; },
    spaces: () => [
      { id: "sp-main", name: "herdr2", folder: "/home/u/Project/herdr2", machine: null },
      { id: "sp-wt", name: "feat-wt", folder: "/home/u/.herdr/worktrees/herdr2/feat-wt", machine: null },
    ],
    agents: () => [
      { address: "a10", space: "sp-main", acp: true, status: "idle", title: "Main Claude", program: { key: "claude", name: "Claude Code" } },
    ],
    terminals: () => [
      { address: "a10", state: "live", acp: true, cwd: "/home/u/Project/herdr2", labels: {} },
    ],
    panes: () => [],
    knownAgents: async () => [],
    closeOverlay: () => { closedCount++; },
    theme: () => ({ popover: "#111", raised: "#1a1a1a", background: "#0d0d0d", border: "#333", hover: "#222", selected: "#333", foreground: "#fff", muted: "#aaa", dim: "#777", accent: "#3b82f6", input: "#444" }),
    settings: () => ({ language: "zh-CN" }),
    shared: (k: string) => sharedStore[k] ?? null,
    setShared(k: string, v: unknown) { sharedStore[k] = v; },
    notify: (n: any) => { notifications.push(n); },
    checking: () => true,
    appWindow: () => ({ height: 900 }),
    normalizeCatalogMap,
    extractLiveAcpCatalog,
    mergeAgentCatalogs,
    needsCatalogFullProbe,
    formatModelCountBadge,
    renderModelDropdownPanel,
    ACP_ALIAS: DEFAULT_ACP_ALIAS,
    effortLabels: (trFn: any) => ({ "": trFn("Default", "默认"), low: trFn("Low", "低"), medium: trFn("Med", "中"), high: trFn("High", "高") }),
    normalizePath: (p: string) => String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, ""),
    samePath: (a: string, b: string) => String(a ?? "").trim() === String(b ?? "").trim(),
    folderBaseName: (p: string) => String(p ?? "").split("/").filter(Boolean).pop() ?? "",
    availablePresets,
    catalogForPreset,
    presetSupportsAcp: (k: string) => k === "claude" || k === "codex",
    resolveMainWorkspaceAgents,
    resolveWorktreeAgents,
    renderMergeSummaryCard,
    renderMergeCleanupToggle,
    ...mergeHelpersMod,
    buildWorktreeMergePrompt,
    buildNewAgentTabArgs,
  };

  const WorktreeMergeController = new Function(...Object.keys(globals), `${mergeDialogSource}; return WorktreeMergeController;`)(...Object.values(globals));

  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (fn: any) => fn({ notify() {} }) };
  const ctrl = new WorktreeMergeController({
    overlay: "ov-merge",
    worktreeSpaceId: "sp-wt",
    worktreeName: "feat-wt",
    worktreeFolder: "/home/u/.herdr/worktrees/herdr2/feat-wt",
    worktreeBranch: "feat-wt",
    mainSpaceId: "sp-main",
    mainSpaceName: "herdr2",
    mainFolder: "/home/u/Project/herdr2",
    machine: null,
  }, cx);

  const tree = ctrl.render(cx).node;
  expect(findById(tree, "wt-merge-preset-claude")).not.toBeNull();
  expect(findById(tree, "wt-merge-model-trigger")).not.toBeNull();
  expect(findById(tree, "wt-merge-eff-high")).not.toBeNull();
  expect(findById(tree, "wt-merge-rt-acp")).toBeNull();
  expect(findById(tree, "wt-merge-rt-cli")).toBeNull();

  // Select model + effort and submit in "new" mode -> launches in main space with worktree: "off".
  ctrl.selectModel("claude-opus-4-6");
  ctrl.effort = "high";
  ctrl.submit(cx);

  expect(ran[0]).toEqual(["space.select", { id: "sp-main" }]);
  expect(ran[1][0]).toBe("tab.new");
  expect(ran[1][1].space).toBe("sp-main");
  expect(ran[1][1].folder).toBe("/home/u/Project/herdr2");
  expect(ran[1][1].argv).toEqual(["claude"]);
  expect(ran[1][1].acp).toBeUndefined();
  expect(ran[1][1].agent).toBeUndefined();
  expect(ran[1][1].model).toBe("claude-opus-4-6");
  expect(ran[1][1].effort).toBe("high");
  expect(ran[1][1].worktree).toBe("off");
  expect(ran[1][1].task).toContain("feat-wt");
  expect(closedCount).toBe(1);

  // Now switch to "existing" mode and submit -> sends merge task to existing main agent `a10`.
  ran.length = 0;
  h2Calls.length = 0;
  ctrl.targetMode = "existing";
  ctrl.selectedExisting = "a10";
  ctrl.submit(cx);
  await Promise.resolve();

  expect(h2Calls).toHaveLength(1);
  expect(h2Calls[0].slice(0, 3)).toEqual(["send", "--json", "a10"]);
  expect(h2Calls[0][3]).toContain("feat-wt");
  expect(ran).toEqual([["agent.focus", { terminal: "a10" }]]);
  expect(closedCount).toBe(2);
  expect(notifications).toHaveLength(2);

  // Verify createAndLaunch error branch uses tcx (never stale outer cx) under strict StaleContext mock.
  const origBuilt = globals.buildNewAgentTabArgs;
  globals.buildNewAgentTabArgs = () => null;
  const StrictMerge = new Function(...Object.keys(globals), `${mergeDialogSource}; return WorktreeMergeController;`)(...Object.values(globals));
  const strictCtrl = new StrictMerge({
    overlay: "ov-merge-strict",
    mainSpaceId: null,
    mainFolder: "/nonexistent/main-wt",
    worktreeFolder: "/wt/sub",
    isTempWorktree: true,
    preferredTargetAgent: "t9c",
  }, makeStrictCx().cx);
  strictCtrl.targetMode = "new";
  let alive = true;
  const tasks: Promise<unknown>[] = [];
  const strictCx = {
    notify() { if (!alive) throw new Error("cx is no longer valid"); },
    spawn(fn: any) {
      tasks.push(Promise.resolve().then(() => fn({ notify() {}, sleep: async () => {} })));
    },
  };
  strictCtrl.submit(strictCx);
  alive = false;
  await Promise.all(tasks);
  expect(strictCtrl.error).toContain("无法构造");
  globals.buildNewAgentTabArgs = origBuilt;
});

test("spaces check() tracks real git worktree mergeStatus across dirty, committed, and merged states", async () => {
  const spacesSource = (await readFile(new URL("../defaults/mods/spaces/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export default class Spaces", "class Spaces")
    .replace(/^export /gm, "");

  const root = realpathSync(mkdtempSync(join(tmpdir(), "herdr-wt-merge-status-")));
  const git = (cwd: string, ...args: string[]) => {
    const r = Bun.spawnSync(["git", ...args], {
      cwd,
      env: {
        ...process.env,
        LC_ALL: "C",
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_AUTHOR_NAME: "Test",
        GIT_AUTHOR_EMAIL: "test@example.com",
        GIT_COMMITTER_NAME: "Test",
        GIT_COMMITTER_EMAIL: "test@example.com",
      },
    });
    if (r.exitCode !== 0) throw new Error(r.stderr.toString());
    return r.stdout.toString().trim();
  };
  const execGit = async (_command: string, args: string[], { cwd }: { cwd: string }) => {
    const r = Bun.spawnSync(["git", ...args], { cwd, env: { ...process.env, LC_ALL: "C" } });
    return { code: r.exitCode, stdout: r.stdout.toString(), stderr: r.stderr.toString() };
  };

  try {
    const mainDir = join(root, "repo");
    const wtDir = join(root, "wt-topic");
    mkdirSync(mainDir, { recursive: true });
    git(mainDir, "init", "-b", "main");
    writeFileSync(join(mainDir, "a.txt"), "init\n");
    git(mainDir, "add", "a.txt");
    git(mainDir, "commit", "-m", "initial");
    git(mainDir, "worktree", "add", "-b", "topic", wtDir);

    let publishedWorktrees: Record<string, any> = {};
    const snap = [
      { id: "sp-main", name: "repo", folder: mainDir, machine: null, tabs: [] },
      { id: "sp-wt", name: "topic", folder: wtDir, machine: null, tabs: [] },
    ];
    const Spaces = new Function(
      "View", "hc", "localStorage", "spaces", "panes", "terminals", "run",
      "v_flex", "h_flex", "div", "svg", "shared", "machines", "exec",
      "window", "watchFolder", "ScrollHandle", "theme", "layout", "setShared", "ScrollKeep",
      "isManagedWorkerWorktreePath", "managedWorkerSpaces", "place", "where", "base",
      "openDiscoveredWorktreeClose", "parseWorktreeListPorcelain", "mergeWorktreeRows", "probeMergeStatus",
      "buildAndPublishDiscoveredWorktrees", "focusTempWorktree", "refreshPairWorktreesCache", "renderWorktreeCategoryRow", "tempWorktreeSubLabel", "formatTempWorktreeTooltip",
      "agents", "h2", "loadFoldedSpaces",
      `${spacesSource}; return Spaces;`,
    )(
      class {}, async () => ({ code: 0, stdout: "{}" }), { getItem: () => null, setItem() {} },
      () => snap, () => [], () => [], () => {},
      element, element, element, element, () => null, () => [], execGit,
      () => ({ active: true }), () => new Promise(() => {}),
      { new: () => ({ scroll_to_item() {}, on_scroll: () => true }) },
      () => ({}), () => ({}), (k: string, v: any) => { if (k === "space.worktrees") publishedWorktrees = v; },
      class { userMoved() {} reveal() { return null; } shrank() { return null; } },
      realIsManagedWorkerWorktreePath, realManagedWorkerSpaces, realPlace, realWhere, realBase,
      realOpenDiscoveredWorktreeClose, realParseWorktreeListPorcelain, realMergeWorktreeRows, realProbeMergeStatus,
      realBuildAndPublishDiscoveredWorktrees, realFocusTempWorktree, realRefreshPairWorktreesCache, realRenderWorktreeCategoryRow, realTempWorktreeSubLabel, realFormatTempWorktreeTooltip,
      () => [], async () => ({ code: 0, stdout: "{}" }), () => new Set(),
    );

    const view = new Spaces();
    view.init({}, { timer: { every() {} }, notify() {}, spawn() {} });
    view.watch = () => {};
    const mainKey = JSON.stringify([null, mainDir]);
    const wtKey = JSON.stringify([null, wtDir]);

    // 1. Fresh clean worktree at main HEAD -> merged.
    await view.check(mainKey, {});
    await view.check(wtKey, {});
    view.ordered();
    expect(publishedWorktrees["sp-wt"].mergeStatus).toEqual({
      state: "merged",
      dirtyCount: 0,
      unmergedCommits: 0,
      parentBranch: "main",
    });

    // 2. Uncommitted edit in worktree -> unmerged (dirtyCount: 1).
    writeFileSync(join(wtDir, "feature.txt"), "wip\n");
    await view.check(wtKey, {});
    view.ordered();
    expect(publishedWorktrees["sp-wt"].mergeStatus).toEqual({
      state: "unmerged",
      dirtyCount: 1,
      unmergedCommits: 0,
      parentBranch: "main",
    });

    // 3. Committed in worktree (ahead of main) -> unmerged (unmergedCommits: 1).
    git(wtDir, "add", "feature.txt");
    git(wtDir, "commit", "-m", "feat: add feature");
    await view.check(wtKey, {});
    view.ordered();
    expect(publishedWorktrees["sp-wt"].mergeStatus).toEqual({
      state: "unmerged",
      dirtyCount: 0,
      unmergedCommits: 1,
      parentBranch: "main",
    });

    // 4. Merged into parent main branch -> merged again!
    git(mainDir, "merge", "--no-ff", "topic", "-m", "merge topic");
    await view.check(mainKey, {});
    await view.check(wtKey, {});
    view.ordered();
    expect(publishedWorktrees["sp-wt"].mergeStatus).toEqual({
      state: "merged",
      dirtyCount: 0,
      unmergedCommits: 0,
      parentBranch: "main",
    });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
