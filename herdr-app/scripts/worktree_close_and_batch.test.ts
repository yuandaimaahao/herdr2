import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  parsePorcelainFiles,
  parseAheadCommits,
  parseDiffStat,
  summarizeChildWorktreeDiff,
  buildChildCloseOverlaySpec,
  buildMergeAndCloseOverlaySpec,
} from "../defaults/mods/worktree/close_model.js";
import {
  availablePresets,
  catalogForPreset,
  resolveMainWorkspaceAgents,
  resolveWorktreeAgents,
  formatRemoveAgentCommand,
  buildWorktreeMergePrompt,
  buildNewAgentTabArgs,
} from "../defaults/mods/worktree/merge_model.js";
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
import { closeSpaceEntry } from "../defaults/mods/spaces/close_helper.js";
import {
  DEFAULT_ACP_ALIAS,
  normalizeCatalogMap,
  extractLiveAcpCatalog,
  mergeAgentCatalogs,
  needsCatalogFullProbe,
  filterCatalogModels,
} from "@herdr/shared/agent_catalog.js";
import { element, findById, textOf, loadStrippedMod, loadSpaceHeaders } from "./test_harness.ts";

const { formatModelCountBadge, renderModelDropdownPanel } = await loadStrippedMod(
  "../defaults/shared/model_picker.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "filterCatalogModels"],
  [element, element, element, element, { new: () => element() }, filterCatalogModels],
  ["formatModelCountBadge", "renderModelDropdownPanel"],
);

const { renderMergeSummaryCard, renderMergeCleanupToggle } = await loadStrippedMod(
  "../defaults/mods/worktree/merge_summary_ui.js",
  ["div", "svg", "v_flex", "h_flex"],
  [element, element, element, element],
  ["renderMergeSummaryCard", "renderMergeCleanupToggle"],
);

const closeDialogSource = (await readFile(new URL("../defaults/mods/worktree/close_dialog.js", import.meta.url), "utf8"))
  .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "")
  .replace("export class WorktreeCloseController", "class WorktreeCloseController");

const mergeDialogSource = (await readFile(new URL("../defaults/mods/worktree/merge_dialog.js", import.meta.url), "utf8"))
  .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "")
  .replace("export class WorktreeMergeController", "class WorktreeMergeController");

const themeStub = () => ({
  popover: "#111", raised: "#1a1a1a", background: "#0d0d0d", border: "#333",
  hover: "#222", selected: "#333", foreground: "#fff", muted: "#aaa",
  dim: "#777", accent: "#3b82f6", input: "#444", danger: "#dc2626", chrome: "#111",
});

test("close_model parses commits, diff stat, dirty files, and builds pre-checked merge-and-close overlay", () => {
  const dirty = parsePorcelainFiles(" M src/app.rs\n?? notes.md\nD  old.txt\n");
  expect(dirty).toEqual([
    { code: "M", path: "src/app.rs", kind: "modified" },
    { code: "??", path: "notes.md", kind: "untracked" },
    { code: "D", path: "old.txt", kind: "deleted" },
  ]);

  const commits = parseAheadCommits("abc1234\tfeat: add dialog\ndef5678\tfix: polish layout\n");
  expect(commits).toEqual([
    { sha: "abc1234", subject: "feat: add dialog" },
    { sha: "def5678", subject: "fix: polish layout" },
  ]);

  const stat = parseDiffStat(" src/app.rs | 12 +++++++-----\n README.md  |  2 ++\n 2 files changed, 9 insertions(+), 5 deletions(-)\n");
  expect(stat.files).toEqual([
    { path: "src/app.rs", changes: "12 +++++++-----" },
    { path: "README.md", changes: "2 ++" },
  ]);
  expect(stat.summary).toContain("2 files changed");

  const diff = summarizeChildWorktreeDiff({
    commits,
    totalCommits: 5,
    diffFiles: stat.files,
    diffSummary: stat.summary,
    dirtyFiles: dirty,
    parentBranch: "main",
    wtBranch: "feat/ui",
  });
  expect(diff.hasDiff).toBe(true);
  expect(diff.commitCount).toBe(5);
  expect(diff.changedFileCount).toBe(2);
  expect(diff.dirtyCount).toBe(3);

  const closeSpec = buildChildCloseOverlaySpec({
    spaceId: "sp-wt1",
    label: "feat/ui",
    worktreeFolder: "/wt/feat-ui",
    branch: "feat/ui",
    parentSpaceId: "sp-main",
    mainName: "herdr2",
    mainFolder: "/repo/herdr2",
  });
  expect(closeSpec?.props.action).toBe("close");
  expect(closeSpec?.props.worktreeSpaceId).toBe("sp-wt1");

  const mergeSpec = buildMergeAndCloseOverlaySpec(closeSpec?.props);
  expect(mergeSpec?.props.action).toBe("merge");
  expect(mergeSpec?.props.cleanupAfterMerge).toBe(true);
  expect(mergeSpec?.props.worktreeBranch).toBe("feat/ui");
});

test("WorktreeCloseController shows parent diff and routes Merge & Close vs Close Without Merging", async () => {
  const ran: Array<[string, any]> = [];
  const overlays: any[] = [];
  let closed = 0;

  const execStub = async (_cmd: string, args: string[]) => {
    const joined = args.join(" ");
    if (joined.includes("--show-toplevel")) return { code: 0, stdout: "/wt/feat-ui\n", stderr: "" };
    if (joined.includes("--git-common-dir")) return { code: 0, stdout: "/repo/herdr2/.git\n", stderr: "" };
    if (joined.includes("symbolic-ref")) return { code: 0, stdout: "feat/ui\n", stderr: "" };
    if (joined.includes("status --porcelain")) return { code: 0, stdout: " M src/main.js\n", stderr: "" };
    if (joined.includes("rev-parse --verify")) return { code: 0, stdout: joined.includes("HEAD") ? "aaaa1111" : "", stderr: "" };
    return { code: 0, stdout: "", stderr: "" };
  };

  let headCalls = 0;
  const execWithDiff = async (cmd: string, args: string[], opts: any) => {
    const joined = args.join(" ");
    if (joined.includes("symbolic-ref")) {
      return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "main\n" : "feat/ui\n", stderr: "" };
    }
    if (joined.includes("rev-parse --verify")) {
      headCalls++;
      return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "1111111\n" : "2222222\n", stderr: "" };
    }
    if (joined.includes("rev-list --count")) return { code: 0, stdout: "2\n", stderr: "" };
    if (joined.includes("log --format=")) return { code: 0, stdout: "2222222\tfeat: add close modal\n3333333\tchore: refactor\n", stderr: "" };
    if (joined.includes("diff --stat")) return { code: 0, stdout: " src/main.js | 18 ++++++++++++++++++\n 1 file changed, 18 insertions(+)\n", stderr: "" };
    return execStub(cmd, args);
  };

  const WorktreeCloseController = new Function(
    "div", "svg", "v_flex", "h_flex", "run", "exec", "spaces", "agents", "terminals", "panes",
    "openOverlay", "closeOverlay", "theme", "settings", "checking", "appWindow",
    "normalizePath", "folderBaseName", "parsePorcelainFiles", "parseAheadCommits", "parseDiffStat",
    "summarizeChildWorktreeDiff", "buildMergeAndCloseOverlaySpec", "resolveWorktreeAgents", "samePath",
    `${closeDialogSource}; return WorktreeCloseController;`,
  )(
    element, element, element, element,
    (cmd: string, args: any) => ran.push([cmd, args]),
    execWithDiff,
    () => [
      { id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null },
      { id: "sp-wt1", name: "feat/ui", folder: "/wt/feat-ui", machine: null },
    ],
    () => [{ address: "a9", space: "sp-wt1", acp: true, status: "idle", title: "Worker" }],
    () => [{ address: "a9", state: "live", acp: true, cwd: "/wt/feat-ui", labels: {} }],
    () => [],
    (spec: any) => overlays.push(spec),
    () => { closed++; },
    themeStub,
    () => ({ language: "zh-CN" }),
    () => false,
    () => ({ height: 800 }),
    (p: string) => String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, ""),
    (p: string) => String(p ?? "").split("/").filter(Boolean).pop() ?? "",
    parsePorcelainFiles,
    parseAheadCommits,
    parseDiffStat,
    summarizeChildWorktreeDiff,
    buildMergeAndCloseOverlaySpec,
    resolveWorktreeAgents,
    (a: string, b: string) => String(a ?? "").trim() === String(b ?? "").trim(),
  );

  let pending: Promise<void> | null = null;
  const cx = {
    focus_handle: () => ({ focus() {} }),
    notify() {},
    spawn: (fn: any) => { pending = fn({ notify() {} }); },
  };
  const ctrl = new WorktreeCloseController({
    overlay: "ov-close",
    worktreeSpaceId: "sp-wt1",
    worktreeName: "feat/ui",
    worktreeFolder: "/wt/feat-ui",
    worktreeBranch: "feat/ui",
    mainSpaceId: "sp-main",
    mainSpaceName: "herdr2",
    mainFolder: "/repo/herdr2",
  }, cx);
  await pending;

  expect(headCalls).toBe(2);
  const tree = ctrl.render().node;
  const rendered = textOf(tree);
  expect(rendered).toContain("关闭子工作区");
  expect(rendered).toContain("领先 2 个提交");
  expect(rendered).toContain("feat: add close modal");
  expect(rendered).toContain("src/main.js");
  expect(rendered).toContain("1 处未提交");
  expect(rendered).toContain("合入并关闭工作区");

  // Click Merge & Close Workspace -> opens merge overlay with cleanupAfterMerge pre-checked.
  findById(tree, "wt-close-merge").click({}, { stop_propagation() {} });
  expect(closed).toBe(1);
  expect(overlays).toHaveLength(1);
  expect(overlays[0].props.action).toBe("merge");
  expect(overlays[0].props.cleanupAfterMerge).toBe(true);
  expect(overlays[0].props.worktreeSpaceId).toBe("sp-wt1");

  // Click Close Without Merging -> closes the child space directly.
  findById(tree, "wt-close-only").click({}, { stop_propagation() {} });
  expect(ran).toEqual([["space.close", { id: "sp-wt1", confirmed: true }]]);
});

test("spaces closeSpaceEntry routes linked worktrees to diff close dialog and main spaces to space.close", () => {
  const overlays: any[] = [];
  const ran: Array<[string, any]> = [];
  const mainByRepo = new Map([["repo-1", { id: "sp-main", name: "herdr2", folder: "/repo/herdr2" }]]);

  closeSpaceEntry(
    { id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null },
    { linked: false, repo: "repo-1", top: "/repo/herdr2", mainFolder: "/repo/herdr2", branch: "main" },
    mainByRepo,
    { openOverlay: (s: any) => overlays.push(s), run: (c: string, a: any) => ran.push([c, a]) },
  );
  expect(ran).toEqual([["space.close", { id: "sp-main" }]]);
  expect(overlays).toHaveLength(0);

  closeSpaceEntry(
    { id: "sp-wt", name: "feat-ui", folder: "/wt/feat-ui", machine: null },
    { linked: true, repo: "repo-1", top: "/wt/feat-ui", mainFolder: "/repo/herdr2", name: "herdr2", branch: "feat-ui" },
    mainByRepo,
    { openOverlay: (s: any) => overlays.push(s), run: (c: string, a: any) => ran.push([c, a]) },
  );
  expect(overlays).toHaveLength(1);
  expect(overlays[0].props.action).toBe("close");
  expect(overlays[0].props.worktreeSpaceId).toBe("sp-wt");
  expect(overlays[0].props.mainSpaceId).toBe("sp-main");
});

test("agents space headers expose Merge All, main workspace close, and child worktree close buttons", async () => {
  const ran: Array<[string, any]> = [];
  const overlays: any[] = [];
  const headers = await loadSpaceHeaders(
    { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge },
    (cmd: string, args: any) => ran.push([cmd, args]),
    (spec: any) => overlays.push(spec),
  );
  const t = themeStub();
  const tr = (_en: string, zh: string) => zh;
  const folded = new Set<string>();
  const wt1 = {
    id: "sp-sp-wt1",
    spaceId: "sp-wt1",
    parentSpaceId: "sp-main",
    label: "feat-1",
    mainName: "herdr2",
    mainFolder: "/repo/herdr2",
    worktreeFolder: "/wt/feat-1",
    branch: "feat-1",
    isSessionWorktree: false,
    mergeStatus: { state: "unmerged", dirtyCount: 1, unmergedCommits: 2, parentBranch: "main" },
    members: [{ address: "a2", status: "working" }],
  };
  const wt2 = {
    id: "wt-session:/wt/sess-2",
    spaceId: null,
    parentSpaceId: "sp-main",
    label: "fix-2",
    mainName: "herdr2",
    mainFolder: "/repo/herdr2",
    worktreeFolder: "/wt/sess-2",
    branch: "fix-2",
    isSessionWorktree: true,
    mergeStatus: { state: "merged", dirtyCount: 0, unmergedCommits: 0, parentBranch: "main" },
    members: [{ address: "a3", status: "idle" }],
  };
  const group = {
    id: "sp-sp-main",
    spaceId: "sp-main",
    machine: null,
    label: "herdr2",
    status: null,
    members: [{ address: "a1", status: "idle" }],
    worktrees: [wt1, wt2],
  };

  const spaceById = new Map([["sp-main", { id: "sp-main", name: "herdr2", folder: "/repo/herdr2" }]]);
  let mergeAllOpened: any = null;
  const mainHeader = headers.renderSpaceGroupHeader(group, false, {
    t, tr, byPriority: false, folded, rankOfStatus: { working: 3, idle: 1 },
    spaceColors: {}, spaceMarks: {}, allMembers: [...group.members, ...wt1.members, ...wt2.members],
    renderStatus: () => element(),
    onMergeAll: (grp: any) => { mergeAllOpened = buildWorktreeBatchMergeOverlaySpec(grp, { spaceById }); },
    onNotify: () => {},
  }).node;

  const mergeAllBtn = findById(mainHeader, "wt-merge-all-sp-main");
  expect(mergeAllBtn).not.toBeNull();
  expect(textOf(mergeAllBtn)).toContain("合入全部");
  mergeAllBtn.click({}, { stop_propagation() {} });
  expect(mergeAllOpened?.props.action).toBe("merge");
  expect(mergeAllOpened?.props.worktrees).toHaveLength(2);
  expect(folded.has("sp-sp-main")).toBe(false);

  const mainCloseBtn = findById(mainHeader, "close-space-sp-main");
  // Close is hover-only: absent until the pointer is on the header.
  expect(mainCloseBtn).toBeNull();
  const hoveredMainHeader = headers.renderSpaceGroupHeader(group, false, {
    t, tr, byPriority: false, folded, rankOfStatus: { working: 3, idle: 1 },
    spaceColors: {}, spaceMarks: {}, allMembers: [...group.members, ...wt1.members, ...wt2.members],
    renderStatus: () => element(),
    onMergeAll: (grp: any) => { mergeAllOpened = buildWorktreeBatchMergeOverlaySpec(grp, { spaceById }); },
    onNotify: () => {},
    hoveredKey: "sp-main",
  }).node;
  const hoveredCloseBtn = findById(hoveredMainHeader, "close-space-sp-main");
  expect(hoveredCloseBtn).not.toBeNull();
  hoveredCloseBtn.click({}, { stop_propagation() {} });
  expect(ran).toEqual([["space.close", { id: "sp-main" }]]);

  let closedWt: any = null;
  let removedWt: any = null;
  const subHeader = headers.renderWorktreeSubHeader(wt2, {
    t, tr, folded, rankOfStatus: { working: 3, idle: 1 },
    renderStatus: () => element(),
    onMerge: () => {},
    onRemove: (item: any) => { removedWt = buildWorktreeRemoveOverlaySpec(item); },
    onClose: (item: any) => { closedWt = buildWorktreeCloseOverlaySpec(item); },
    onNotify: () => {},
  }).node;
  const subRemoveBtn = findById(subHeader, "wt-remove-wt-session:/wt/sess-2");
  // Remove/close (and Merge on an already-merged worktree) are hover-only too.
  expect(subRemoveBtn).toBeNull();
  expect(findById(subHeader, "wt-close-wt-session:/wt/sess-2")).toBeNull();
  expect(findById(subHeader, "wt-merge-wt-session:/wt/sess-2")).toBeNull();
  const hoveredSubHeader = headers.renderWorktreeSubHeader(wt2, {
    t, tr, folded, rankOfStatus: { working: 3, idle: 1 },
    renderStatus: () => element(),
    onMerge: () => {},
    onRemove: (item: any) => { removedWt = buildWorktreeRemoveOverlaySpec(item); },
    onClose: (item: any) => { closedWt = buildWorktreeCloseOverlaySpec(item); },
    onNotify: () => {},
    hoveredKey: "wt-session:/wt/sess-2",
  }).node;
  const hoveredRemoveBtn = findById(hoveredSubHeader, "wt-remove-wt-session:/wt/sess-2");
  expect(hoveredRemoveBtn).not.toBeNull();
  hoveredRemoveBtn.click({}, { stop_propagation() {} });
  expect(removedWt?.props.action).toBe("remove");
  expect(removedWt?.props.deleteBranch).toBe(true);
  expect(removedWt?.props.removeAgents).toBe(true);
  expect(removedWt?.props.folder).toBe("/wt/sess-2");
  expect(folded.has(wt2.id)).toBe(false);

  const subCloseBtn = findById(hoveredSubHeader, "wt-close-wt-session:/wt/sess-2");
  expect(subCloseBtn).not.toBeNull();
  subCloseBtn.click({}, { stop_propagation() {} });
  expect(closedWt?.props.action).toBe("close");
  expect(closedWt?.props.isSessionWorktree).toBe(true);
  expect(closedWt?.props.worktreeFolder).toBe("/wt/sess-2");
});

test("merge cleanup resolves corresponding worktree agents and includes permanent removal commands in single and batch prompts", () => {
  const matched = resolveWorktreeAgents({
    worktreeSpaceId: "sp-wt1",
    worktreeFolder: "/wt/feat-1",
    machine: null,
    agentsList: [
      { address: "a1", space: "sp-main", acp: true, title: "Main" },
      { address: "a2", space: "sp-wt1", acp: true, title: "WT ACP" },
      { address: "t5", space: "sp-wt1", acp: false, title: "WT CLI" },
    ],
    terminalsList: [
      { address: "a1", state: "live", acp: true, cwd: "/repo/herdr2", labels: {} },
      { address: "a2", state: "live", acp: true, cwd: "/wt/feat-1", lineage: { worktree_path: "/wt/feat-1" }, labels: {} },
      { address: "t5", state: "live", cwd: "/wt/feat-1", labels: {} },
    ],
    excludeAddresses: ["a1"],
  });
  expect(matched.map((a) => a.address)).toEqual(["a2", "t5"]);
  expect(formatRemoveAgentCommand("a2")).toBe('h2 kill "a2" 2>/dev/null; h2 rm "a2"');

  const singlePrompt = buildWorktreeMergePrompt({
    worktreeBranch: "feat-1",
    worktreeFolder: "/wt/feat-1",
    worktreeSpaceId: "sp-wt1",
    cleanupAgents: matched,
    mainFolder: "/repo/herdr2",
    mainBranch: "main",
    cleanupAfterMerge: true,
    isZh: true,
  });
  expect(singlePrompt).toContain('h2 kill "a2" 2>/dev/null; h2 rm "a2"');
  expect(singlePrompt).toContain('h2 kill "t5" 2>/dev/null; h2 rm "t5"');
  expect(singlePrompt).toContain('git worktree remove "/wt/feat-1"');
  expect(singlePrompt).toContain('git branch -d "feat-1"');
  expect(singlePrompt).toContain("不进回收站");

  const batchPrompt = buildWorktreeMergePrompt({
    worktrees: [
      { worktreeBranch: "feat-1", worktreeFolder: "/wt/feat-1", worktreeSpaceId: "sp-wt1" },
      { worktreeBranch: "fix-2", worktreeFolder: "/wt/fix-2", worktreeSpaceId: null },
    ],
    cleanupAgents: [...matched, { address: "a8", displayName: "Session Agent" }],
    mainFolder: "/repo/herdr2",
    mainBranch: "main",
    cleanupAfterMerge: true,
    isZh: true,
  });
  expect(batchPrompt).toContain("2 个子 Worktree");
  expect(batchPrompt).toContain("feat-1");
  expect(batchPrompt).toContain("fix-2");
  expect(batchPrompt).toContain('h2 kill "a8" 2>/dev/null; h2 rm "a8"');
  expect(batchPrompt).toContain('git worktree remove "/wt/fix-2" && git branch -d "fix-2"');
});

test("WorktreeMergeController supports batch mode and honors pre-checked cleanupAfterMerge", () => {
  const ran: Array<[string, any]> = [];
  const makeInput = (initial = "") => {
    let val = initial;
    return { on() {}, focus() {}, set_auto_grow() {}, value: () => val, set_value(v: string) { val = v; } };
  };
  const WorktreeMergeController = new Function(
    "div", "svg", "image", "v_flex", "h_flex", "InputState", "TextareaState", "Textarea",
    "run", "exec", "h2", "spaces", "agents", "terminals", "panes", "knownAgents",
    "closeOverlay", "theme", "settings", "shared", "setShared", "notify", "checking", "appWindow",
    "normalizeCatalogMap", "extractLiveAcpCatalog", "mergeAgentCatalogs", "needsCatalogFullProbe",
    "formatModelCountBadge", "renderModelDropdownPanel", "ACP_ALIAS", "effortLabels",
    "normalizePath", "samePath", "folderBaseName", "availablePresets", "catalogForPreset",
    "presetSupportsAcp", "resolveMainWorkspaceAgents", "resolveWorktreeAgents",
    "renderMergeSummaryCard", "renderMergeCleanupToggle", "buildWorktreeMergePrompt", "buildNewAgentTabArgs",
    `${mergeDialogSource}; return WorktreeMergeController;`,
  )(
    element, element, element, element, element,
    { new: (o?: any) => makeInput(o?.value ?? "") },
    { new: (o?: any) => makeInput(o?.value ?? "") },
    { new: () => element() },
    (cmd: string, args: any) => ran.push([cmd, args]),
    async () => ({ code: 0, stdout: "", stderr: "" }),
    async () => ({ code: 0, stdout: "{}" }),
    () => [{ id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null }],
    () => [
      { address: "a2", space: "sp-wt1", acp: true, title: "WT1" },
      { address: "a3", space: "sp-main", acp: true, title: "WT2" },
    ],
    () => [
      { address: "a2", state: "live", acp: true, cwd: "/wt/feat-1", labels: {} },
      { address: "a3", state: "live", acp: true, cwd: "/wt/fix-2", lineage: { worktree_path: "/wt/fix-2" }, labels: {} },
    ],
    () => [],
    async () => [],
    () => {},
    themeStub,
    () => ({ language: "zh-CN" }),
    (k: string) => k === "new-menu.agents" ? { "": [{ key: "claude", name: "Claude Code", run: ["claude"], installed: true }] } : null,
    () => {},
    () => {},
    () => true,
    () => ({ height: 900 }),
    normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe,
    formatModelCountBadge, renderModelDropdownPanel, DEFAULT_ACP_ALIAS,
    (trFn: any) => ({ "": trFn("Default", "默认") }),
    (p: string) => String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, ""),
    (a: string, b: string) => String(a ?? "").trim() === String(b ?? "").trim(),
    (p: string) => String(p ?? "").split("/").filter(Boolean).pop() ?? "",
    availablePresets, catalogForPreset,
    () => true,
    resolveMainWorkspaceAgents, resolveWorktreeAgents,
    renderMergeSummaryCard, renderMergeCleanupToggle, buildWorktreeMergePrompt, buildNewAgentTabArgs,
  );

  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn() {} };
  const ctrl = new WorktreeMergeController({
    overlay: "ov-batch",
    mainSpaceId: "sp-main",
    mainSpaceName: "herdr2",
    mainFolder: "/repo/herdr2",
    cleanupAfterMerge: true,
    worktrees: [
      { worktreeSpaceId: "sp-wt1", worktreeName: "feat-1", worktreeFolder: "/wt/feat-1", worktreeBranch: "feat-1", mergeStatus: { state: "unmerged" } },
      { worktreeSpaceId: null, worktreeName: "fix-2", worktreeFolder: "/wt/fix-2", worktreeBranch: "fix-2", mergeStatus: { state: "unmerged" } },
    ],
  }, cx);

  expect(ctrl.isBatch).toBe(true);
  expect(ctrl.cleanupAfterMerge).toBe(true);
  const tree = ctrl.render(cx).node;
  expect(textOf(tree)).toContain("合入全部 Worktree");
  expect(textOf(tree)).toContain("合入后移除 Worktree、分支及对应智能体");
  expect(textOf(tree)).toContain("2 个对应智能体");

  ctrl.submit(cx);
  const tabNew = ran.find((r) => r[0] === "tab.new");
  expect(tabNew?.[1].name).toBe("合入全部 (2)");
  expect(tabNew?.[1].task).toContain('h2 kill "a2" 2>/dev/null; h2 rm "a2"');
  expect(tabNew?.[1].task).toContain('h2 kill "a3" 2>/dev/null; h2 rm "a3"');
});
