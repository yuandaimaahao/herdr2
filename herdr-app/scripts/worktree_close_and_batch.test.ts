import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  parsePorcelainFiles,
  parseAheadCommits,
  parseDiffStat,
  summarizeChildWorktreeDiff,
  buildChildCloseOverlaySpec,
  buildMergeAndCloseOverlaySpec,
  closeActionLabel,
} from "../defaults/mods/worktree/close_model.js";
import {
  availablePresets,
  catalogForPreset,
  resolveMainWorkspaceAgents,
  resolveWorktreeAgents,
  formatRemoveAgentCommand,
  buildWorktreeMergePrompt,
  buildNewAgentTabArgs,
  normalizePath,
  samePath,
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
import { element, findById, textOf, loadStrippedMod, loadSpaceHeaders, makeStrictCx } from "./test_harness.ts";
import {
  parsePairWorktreeForPath, resolveTempWorktreeContext, countUnmergedCherryCommits,
  parseH2ErrorMessage, isNotBoundPairError, collectTempSubAgents, removeManagedWorktreeDir,
} from "../defaults/mods/worktree/temp_close_helpers.js";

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
const mergeHelpersMod = await loadStrippedMod(
  "../defaults/mods/worktree/merge_helpers.js",
  ["exec"],
  [async () => ({ code: 0, stdout: "", stderr: "" })],
  ["withAlpha", "runGit", "statusBadgeMeta", "mergeCleanupAgentsList"],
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

// The dialog's git plumbing, bound to the exec answerer a test provides.
async function loadGitHelpers(execImpl: any) {
  return loadStrippedMod(
    "../defaults/mods/worktree/git_helpers.js",
    ["exec", "normalizePath", "samePath"],
    [execImpl, normalizePath, samePath],
    ["git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules"],
  );
}
const { isManagedWorkerWorktreePath } = await loadGitHelpers(null);

// Builds a WorktreeCloseController with the full host surface stubbed and the real
// git plumbing answering from `execImpl`; resolves once its initial diff load ran.
async function buildCloseController(
  props: any,
  execImpl: any,
  hooks: { ran?: Array<[string, any]>; overlays?: any[]; closed?: () => void; spacesList?: any[]; agentsList?: any[]; terminalsList?: any[]; panesList?: any[]; h2Impl?: any; strict?: boolean } = {},
) {
  const ran = hooks.ran ?? [];
  const overlays = hooks.overlays ?? [];
  const gh = await loadGitHelpers(execImpl);
  const WorktreeCloseController = new Function(
    "div", "svg", "v_flex", "h_flex", "run", "exec", "h2", "spaces", "agents", "terminals", "panes",
    "openOverlay", "closeOverlay", "theme", "settings", "checking", "appWindow",
    "normalizePath", "folderBaseName", "parsePorcelainFiles", "parseAheadCommits", "parseDiffStat",
    "summarizeChildWorktreeDiff", "buildMergeAndCloseOverlaySpec", "closeActionLabel", "resolveWorktreeAgents", "samePath",
    "git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules",
    "parsePairWorktreeForPath", "resolveTempWorktreeContext", "countUnmergedCherryCommits",
    "parseH2ErrorMessage", "isNotBoundPairError", "collectTempSubAgents", "removeManagedWorktreeDir",
    `${closeDialogSource}; return WorktreeCloseController;`,
  )(
    element, element, element, element,
    (cmd: string, args: any) => ran.push([cmd, args]),
    execImpl,
    hooks.h2Impl ?? (async (args: string[]) => {
      ran.push([`h2 ${args[0]}`, args]);
      return { code: 0, stdout: "", stderr: "" };
    }),
    () => hooks.spacesList ?? [],
    () => hooks.agentsList ?? [],
    () => hooks.terminalsList ?? [],
    () => hooks.panesList ?? [],
    (spec: any) => overlays.push(spec),
    () => { hooks.closed?.(); },
    themeStub,
    () => ({ language: "zh-CN" }),
    () => false,
    () => ({ height: 800 }),
    (p: string) => String(p ?? "").trim().replace(/\\/g, "/").replace(/\/+$/, ""),
    (p: string) => String(p ?? "").split("/").filter(Boolean).pop() ?? "",
    parsePorcelainFiles, parseAheadCommits, parseDiffStat,
    summarizeChildWorktreeDiff, buildMergeAndCloseOverlaySpec, closeActionLabel, resolveWorktreeAgents,
    (a: string, b: string) => String(a ?? "").trim() === String(b ?? "").trim(),
    gh.git, gh.isManagedWorkerWorktreePath, gh.isWorktreeAlreadyRemoved, gh.repoOf, gh.submodules,
    parsePairWorktreeForPath, resolveTempWorktreeContext, countUnmergedCherryCommits,
    parseH2ErrorMessage, isNotBoundPairError, collectTempSubAgents, removeManagedWorktreeDir,
  );
  const strict = makeStrictCx();
  const cx = hooks.strict
    ? strict.cx
    : {
        focus_handle: () => ({ focus() {} }),
        notify() {},
        spawn: (fn: any) => { const p = fn({ notify() {} }); strict.tasks.push(p); return p; },
      };
  const ctrl = new WorktreeCloseController(props, cx);
  await strict.flush();
  await new Promise((r) => setTimeout(r, 0));
  return { ctrl, cx, strict };
}

// A plain child-worktree repo: /wt/feat-ui checked out from /repo/herdr2 on feat/ui.
function closeGitMock(overrides: Record<string, any> = {}) {
  return async (_cmd: string, args: string[], opts?: any) => {
    const joined = args.join(" ");
    const hit = Object.keys(overrides).find((k) => joined.includes(k));
    if (hit) {
      const v = overrides[hit];
      return typeof v === "function" ? v(args, opts) : v;
    }
    if (joined.includes("--show-toplevel")) return { code: 0, stdout: "/wt/feat-ui\n", stderr: "" };
    if (joined.includes("--git-common-dir")) return { code: 0, stdout: "/repo/herdr2/.git\n", stderr: "" };
    if (joined.includes("--absolute-git-dir")) return { code: 0, stdout: "/wt/feat-ui/.git\n", stderr: "" };
    if (joined.includes("symbolic-ref")) return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "main\n" : "feat/ui\n", stderr: "" };
    if (joined.includes("rev-parse --verify") && joined.includes("HEAD")) {
      return { code: 0, stdout: opts?.cwd === "/repo/herdr2" ? "1111111\n" : "2222222\n", stderr: "" };
    }
    if (joined.includes("rev-list --count")) return { code: 0, stdout: "1\n", stderr: "" };
    if (joined.includes("log --format=")) return { code: 0, stdout: "2222222\tfeat: wip\n", stderr: "" };
    if (joined.includes("diff --stat")) return { code: 0, stdout: "", stderr: "" };
    if (joined.includes("status --porcelain")) return { code: 0, stdout: "", stderr: "" };
    if (joined.includes("worktree list")) return { code: 0, stdout: "/repo/herdr2\n", stderr: "" };
    if (joined.includes("config") && joined.includes("get-regexp")) return { code: 1, stdout: "", stderr: "" };
    return { code: 0, stdout: "", stderr: "" };
  };
}
const closeProps = (extra: any = {}) => ({
  overlay: "ov-close",
  worktreeSpaceId: "sp-wt1",
  worktreeName: "feat/ui",
  worktreeFolder: "/wt/feat-ui",
  worktreeBranch: "feat/ui",
  mainSpaceId: "sp-main",
  mainSpaceName: "herdr2",
  mainFolder: "/repo/herdr2",
  ...extra,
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

  const gh1 = await loadGitHelpers(execWithDiff);
  const WorktreeCloseController = new Function(
    "div", "svg", "v_flex", "h_flex", "run", "exec", "h2", "spaces", "agents", "terminals", "panes",
    "openOverlay", "closeOverlay", "theme", "settings", "checking", "appWindow",
    "normalizePath", "folderBaseName", "parsePorcelainFiles", "parseAheadCommits", "parseDiffStat",
    "summarizeChildWorktreeDiff", "buildMergeAndCloseOverlaySpec", "closeActionLabel", "resolveWorktreeAgents", "samePath",
    "git", "isManagedWorkerWorktreePath", "isWorktreeAlreadyRemoved", "repoOf", "submodules",
    "parsePairWorktreeForPath", "resolveTempWorktreeContext", "countUnmergedCherryCommits",
    "parseH2ErrorMessage", "isNotBoundPairError", "collectTempSubAgents", "removeManagedWorktreeDir",
    `${closeDialogSource}; return WorktreeCloseController;`,
  )(
    element, element, element, element,
    (cmd: string, args: any) => ran.push([cmd, args]),
    execWithDiff,
    async () => ({ code: 0, stdout: "", stderr: "" }),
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
    closeActionLabel,
    resolveWorktreeAgents,
    (a: string, b: string) => String(a ?? "").trim() === String(b ?? "").trim(),
    gh1.git, isManagedWorkerWorktreePath, gh1.isWorktreeAlreadyRemoved, gh1.repoOf, gh1.submodules,
    parsePairWorktreeForPath, resolveTempWorktreeContext, countUnmergedCherryCommits,
    parseH2ErrorMessage, isNotBoundPairError, collectTempSubAgents, removeManagedWorktreeDir,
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

  // Uncheck deletion so wt-close-only performs plain close -> closes the child space directly.
  ctrl.deleteWorktree = false;
  ctrl.deleteBranch = false;
  const plainTree = ctrl.render().node;
  findById(plainTree, "wt-close-only").click({}, { stop_propagation() {} });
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
    "withAlpha", "runGit", "statusBadgeMeta", "mergeCleanupAgentsList",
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
    mergeHelpersMod.withAlpha, mergeHelpersMod.runGit, mergeHelpersMod.statusBadgeMeta, mergeHelpersMod.mergeCleanupAgentsList,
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

test("closeSpaceEntry falls back to the published worktree map when git has not answered yet", () => {
  const overlays: any[] = [];
  const ran: Array<[string, any]> = [];
  const shared = () => ({
    "sp-wt": { linked: true, parentSpaceId: "sp-main", mainName: "herdr2", mainFolder: "/repo/herdr2", worktreeFolder: "/wt/feat-ui", branch: "feat/ui", machine: null },
  });
  closeSpaceEntry(
    { id: "sp-wt", name: "feat-ui", folder: "/wt/feat-ui", machine: null },
    null,
    null,
    { openOverlay: (s: any) => overlays.push(s), run: (c: string, a: any) => ran.push([c, a]), shared },
  );
  expect(overlays).toHaveLength(1);
  expect(overlays[0].props.action).toBe("close");
  expect(overlays[0].props.worktreeSpaceId).toBe("sp-wt");
  expect(overlays[0].props.mainSpaceId).toBe("sp-main");
  expect(overlays[0].props.worktreeBranch).toBe("feat/ui");
  // An ordinary space (not in the map) still closes directly.
  closeSpaceEntry(
    { id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null },
    null,
    null,
    { openOverlay: (s: any) => overlays.push(s), run: (c: string, a: any) => ran.push([c, a]), shared },
  );
  expect(ran).toEqual([["space.close", { id: "sp-main" }]]);
});

test("close dialog deletion options: defaults ON, coupling, clamping, and button labels", async () => {
  const { ctrl } = await buildCloseController(closeProps(), closeGitMock());
  expect(ctrl.deleteWorktree).toBe(true);
  expect(ctrl.deleteBranch).toBe(true);
  expect(ctrl.branchDeletable).toBe(true);
  expect(ctrl.canDeleteWorktree()).toBe(true);

  let tree = ctrl.render().node;
  expect(findById(tree, "wt-close-delete-wt")).toBeTruthy();
  expect(findById(tree, "wt-close-delete-branch")).toBeTruthy();
  expect(textOf(tree)).toContain("关闭并删除 Worktree 和分支");

  // Unchecking the worktree clears the branch with it.
  findById(tree, "wt-close-delete-wt").click({}, { stop_propagation() {} });
  expect(ctrl.deleteWorktree).toBe(false);
  expect(ctrl.deleteBranch).toBe(false);
  tree = ctrl.render().node;
  expect(textOf(tree)).toContain("仅关闭工作区");

  // Checking the branch implies deleting the worktree.
  findById(tree, "wt-close-delete-branch").click({}, { stop_propagation() {} });
  expect(ctrl.deleteBranch).toBe(true);
  expect(ctrl.deleteWorktree).toBe(true);
  tree = ctrl.render().node;
  expect(textOf(tree)).toContain("关闭并删除 Worktree 和分支");
  expect(textOf(tree)).toContain("强制删除分支");
});

test("close dialog: a parent-checked-out branch or detached HEAD has no branch toggle", async () => {
  const parentHolds = await buildCloseController(closeProps(), closeGitMock({
    "show-ref --verify --quiet refs/heads/feat/ui": { code: 0, stdout: "", stderr: "" },
    "symbolic-ref": (args: string[], opts: any) => ({ code: 0, stdout: `${opts?.cwd === "/repo/herdr2" ? "feat/ui" : "feat/ui"}\n`, stderr: "" }),
  }));
  expect(parentHolds.ctrl.branchDeletable).toBe(false);
  expect(parentHolds.ctrl.deleteBranch).toBe(false);
  expect(parentHolds.ctrl.deleteWorktree).toBe(true);
  expect(findById(parentHolds.ctrl.render().node, "wt-close-delete-branch")).toBeNull();

  const detached = await buildCloseController(closeProps(), closeGitMock({
    "symbolic-ref": (args: string[], opts: any) => (opts?.cwd === "/repo/herdr2" ? { code: 0, stdout: "main\n", stderr: "" } : { code: 1, stdout: "", stderr: "" }),
    "show-ref --verify --quiet refs/heads/": { code: 1, stdout: "", stderr: "" },
  }));
  expect(detached.ctrl.branchDeletable).toBe(false);
  expect(detached.ctrl.deleteBranch).toBe(false);
  expect(detached.ctrl.deleteWorktree).toBe(true);
  expect(findById(detached.ctrl.render().node, "wt-close-delete-branch")).toBeNull();
});

test("close dialog: closing without deletion only closes the space, touching no git state", async () => {
  const ran: Array<[string, any]> = [];
  const gitLog: string[][] = [];
  let closed = 0;
  const execImpl = async (cmd: string, args: string[]) => { gitLog.push(args); return closeGitMock()(cmd, args); };
  const { ctrl, cx } = await buildCloseController(closeProps({ deleteWorktree: false, deleteBranch: false }), execImpl, { ran, closed: () => closed++ });
  await ctrl.closeOnly(cx);
  expect(ran).toEqual([["space.close", { id: "sp-wt1", confirmed: true }]]);
  expect(closed).toBe(1);
  expect(ctrl.error).toBe("");
  expect(gitLog.some((a) => a.includes("worktree") && a.includes("remove"))).toBe(false);
  expect(gitLog.some((a) => a.includes("branch") && (a.includes("-d") || a.includes("-D")))).toBe(false);
});

test("close dialog: deleteWorktree removes the worktree and keeps the branch when deleteBranch is false", async () => {
  const ran: Array<[string, any]> = [];
  const gitLog: string[][] = [];
  let closed = 0;
  const execImpl = async (cmd: string, args: string[], opts?: any) => {
    gitLog.push(args);
    return closeGitMock({
      "status --porcelain": { code: 0, stdout: " M src/main.js\n", stderr: "" },
      "worktree remove": { code: 0, stdout: "", stderr: "" },
    })(cmd, args, opts);
  };
  const { ctrl, cx } = await buildCloseController(closeProps({ deleteWorktree: true, deleteBranch: false }), execImpl, { ran, closed: () => closed++, spacesList: [{ id: "sp-wt1", name: "feat/ui", folder: "/wt/feat-ui", machine: null }] });
  expect(ctrl.deleteWorktree).toBe(true);
  expect(ctrl.deleteBranch).toBe(false);
  await ctrl.closeOnly(cx);
  expect(closed).toBe(1);
  expect(ctrl.error).toBe("");
  const remove = gitLog.find((a) => a.includes("worktree") && a.includes("remove"));
  expect(remove).toBeTruthy();
  expect(remove).toContain("--force");
  expect(gitLog.some((a) => a.includes("branch") && (a.includes("-d") || a.includes("-D")))).toBe(false);
  expect(ran[0]).toEqual(["space.close", { id: "sp-wt1", confirmed: true }]);
});

test("close dialog: deleteWorktree + deleteBranch removes both, falling back to -D when unmerged", async () => {
  const gitLog: string[][] = [];
  let closed = 0;
  const execImpl = async (cmd: string, args: string[], opts?: any) => {
    gitLog.push(args);
    return closeGitMock({
      "worktree remove": { code: 0, stdout: "", stderr: "" },
      "branch -d": { code: 1, stdout: "", stderr: "error: the branch 'feat/ui' is not fully merged" },
      "branch -D": { code: 0, stdout: "", stderr: "" },
    })(cmd, args, opts);
  };
  const { ctrl, cx } = await buildCloseController(closeProps({ deleteWorktree: true, deleteBranch: true }), execImpl, { closed: () => closed++ });
  await ctrl.closeOnly(cx);
  expect(closed).toBe(1);
  expect(ctrl.error).toBe("");
  expect(gitLog.some((a) => a.includes("branch") && a.includes("-d"))).toBe(true);
  expect(gitLog.some((a) => a.includes("branch") && a.includes("-D"))).toBe(true);
  expect(gitLog.findIndex((a) => a.includes("worktree remove"))).toBeLessThan(gitLog.findIndex((a) => a.includes("branch") && a.includes("-d")));
});

test("close dialog: main checkout still refuses deletion while Pair temp worktree allows temp close flow", async () => {
  const gitLog: string[][] = [];
  let closed = 0;
  const execImpl = async (cmd: string, args: string[]) => { gitLog.push(args); return { code: 0, stdout: "", stderr: "" }; };

  const mainCheckout = await buildCloseController(closeProps({ worktreeFolder: "/repo/herdr2", deleteWorktree: true }), execImpl);
  expect(mainCheckout.ctrl.canDeleteWorktree()).toBe(false);
  expect(mainCheckout.ctrl.deleteWorktree).toBe(false);
  await mainCheckout.ctrl.closeOnly(mainCheckout.cx);
  expect(mainCheckout.ctrl.error).toBe("");
  expect(gitLog.some((a) => a.includes("worktree remove"))).toBe(false);

  const ran: Array<[string, any]> = [];
  const temp = await buildCloseController(
    closeProps({
      worktreeSpaceId: null,
      worktreeFolder: "/state/herdr2/default/pair/worktrees/herdr2-wt-abc123",
      worktreeBranch: "herdr2/task/dp_1",
      mainFolder: "/state/sessions/main-wt",
      mainAgentAddr: "t9c",
      subAgentAddr: "a_sub",
      isTempWorktree: true,
    }),
    closeGitMock({
      "--show-toplevel": { code: 0, stdout: "/state/herdr2/default/pair/worktrees/herdr2-wt-abc123\n", stderr: "" },
      "--git-common-dir": { code: 0, stdout: "/repo/herdr2/.git\n", stderr: "" },
      "status --porcelain": { code: 0, stdout: " M src/sub.js\n", stderr: "" },
      "rev-parse --verify": (args: string[], opts: any) => ({ code: 0, stdout: opts?.cwd === "/state/sessions/main-wt" ? "1111111\n" : "2222222\n", stderr: "" }),
      "rev-list --count": { code: 0, stdout: "1\n", stderr: "" },
      "log --format=": { code: 0, stdout: "2222222\tsub: fix bug\n", stderr: "" },
      "worktree remove": { code: 0, stdout: "", stderr: "" },
    }),
    {
      ran,
      closed: () => closed++,
      agentsList: [{ address: "a_sub", acp: true, status: "idle", title: "Pair Sub" }],
      terminalsList: [
        { address: "a_sub", state: "live", acp: true, cwd: "/state/herdr2/default/pair/worktrees/herdr2-wt-abc123", labels: { "pair.role": "sub", "pair.main": "t9c" } },
        { address: "t9c", state: "live", acp: false, cwd: "/state/sessions/main-wt", labels: { "pair.sub": "a_sub" } },
      ],
    },
  );
  expect(temp.ctrl.isTempWorktree).toBe(true);
  expect(temp.ctrl.canDeleteWorktree()).toBe(true);
  const tree = temp.ctrl.render().node;
  expect(textOf(tree)).toContain("关闭临时工作树");
  expect(findById(tree, "wt-close-sub-agents")).toBeTruthy();
  expect(textOf(tree)).toContain("同步关闭");
  expect(findById(tree, "wt-close-temp-merge-prompt")).toBeTruthy();
  expect(textOf(tree)).toContain("合入到上级工作树并关闭");
  await temp.ctrl.closeOnly(temp.cx);
  expect(closed).toBe(1);
  expect(temp.ctrl.error).toBe("");
  expect(ran.some(([cmd, args]) => cmd === "h2 pair" && args.includes("unbind") && args.includes("t9c"))).toBe(true);
});

test("close dialog: a git failure keeps the dialog open and shows the error", async () => {
  let closed = 0;
  const execImpl = async (cmd: string, args: string[], opts?: any) => closeGitMock({
    "worktree remove": { code: 128, stdout: "", stderr: "fatal: failed to remove some subdirectories" },
  })(cmd, args, opts);
  const { ctrl, cx } = await buildCloseController(closeProps({ deleteWorktree: true }), execImpl, { closed: () => closed++ });
  await ctrl.closeOnly(cx);
  expect(closed).toBe(0);
  expect(ctrl.busy).toBe(false);
  expect(ctrl.error).toContain("failed to remove");
});

test("agents header close on a standalone linked worktree space opens the close dialog", async () => {
  const overlays: any[] = [];
  const ran: Array<[string, any]> = [];
  const headers = await loadSpaceHeaders(
    { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge },
    (c: string, a: any) => ran.push([c, a]),
    (s: any) => overlays.push(s),
    () => ({ "sp-wt": { linked: true, parentSpaceId: "sp-main", mainName: "herdr2", mainFolder: "/repo/herdr2", worktreeFolder: "/wt/feat-ui", branch: "feat/ui", machine: null } }),
  );
  const el = headers.renderSpaceGroupHeader(
    { id: "sp-wt", spaceId: "sp-wt", label: "feat-ui", status: "idle", worktrees: [] },
    false,
    {
      t: themeStub(),
      tr: (en: string) => en,
      byPriority: false,
      folded: new Set(),
      rankOfStatus: { idle: 1, working: 2 },
      spaceColors: {},
      spaceMarks: {},
      allMembers: [{ address: "a1", status: "idle" }],
      renderStatus: () => element(),
      hoveredKey: "sp-wt",
    },
  );
  findById(el.node, "close-space-sp-wt").click({}, { stop_propagation() {} });
  expect(overlays).toHaveLength(1);
  expect(overlays[0].props.action).toBe("close");
  expect(overlays[0].props.worktreeSpaceId).toBe("sp-wt");
  expect(overlays[0].props.mainSpaceId).toBe("sp-main");
  expect(ran).toEqual([]);

  // An ordinary (non-linked) workspace still closes directly.
  const plain = await loadSpaceHeaders(
    { formatWorktreeMergeStatus, summarizeGroupWorktreeMerge },
    (c: string, a: any) => ran.push([c, a]),
    (s: any) => overlays.push(s),
    () => null,
  );
  const el2 = plain.renderSpaceGroupHeader(
    { id: "sp-main", spaceId: "sp-main", label: "herdr2", status: "idle", worktrees: [] },
    false,
    {
      t: themeStub(),
      tr: (en: string) => en,
      byPriority: false,
      folded: new Set(),
      rankOfStatus: { idle: 1, working: 2 },
      spaceColors: {},
      spaceMarks: {},
      allMembers: [{ address: "a1", status: "idle" }],
      renderStatus: () => element(),
      hoveredKey: "sp-main",
    },
  );
  findById(el2.node, "close-space-sp-main").click({}, { stop_propagation() {} });
  expect(ran).toEqual([["space.close", { id: "sp-main" }]]);
});

test("close dialog: strict StaleContext cx passes closeOnly, toggles, bound agents list, and disables Merge when no diff", async () => {
  let closed = 0;
  const ran: Array<[string, any]> = [];
  const overlays: any[] = [];
  const { ctrl } = await buildCloseController(
    closeProps({ deleteWorktree: true, deleteBranch: true }),
    closeGitMock({
      "status --porcelain": { code: 0, stdout: "", stderr: "" },
      "rev-list --count": { code: 0, stdout: "0\n", stderr: "" },
      "worktree remove": { code: 0, stdout: "", stderr: "" },
      "branch -d": { code: 0, stdout: "", stderr: "" },
    }),
    {
      ran,
      overlays,
      strict: true,
      closed: () => closed++,
      spacesList: [{ id: "sp-wt1", name: "feat/ui", folder: "/wt/feat-ui", machine: null }],
      agentsList: [{ address: "a9", space: "sp-wt1", acp: true, status: "working", title: "UI Worker" }],
      terminalsList: [{ address: "a9", state: "live", acp: true, cwd: "/wt/feat-ui", labels: {} }],
    },
  );
  // No diff -> Merge button is greyed out and clicking is a no-op.
  expect(ctrl.diff.hasDiff).toBe(false);
  const tree = ctrl.render().node;
  expect(findById(tree, "wt-close-agents")).toBeTruthy();
  expect(textOf(tree)).toContain("同步关闭");
  expect(textOf(tree)).toContain("UI Worker");
  findById(tree, "wt-close-merge").click({}, { stop_propagation() {} });
  expect(closed).toBe(0);
  expect(overlays).toHaveLength(0);

  // Toggling worktree/branch under strict cx (expires right after click turn) must never throw StaleContext.
  const toggleCx = makeStrictCx();
  ctrl.toggleDeleteWorktree(toggleCx.cx);
  ctrl.toggleDeleteWorktree(toggleCx.cx);
  await toggleCx.flush();
  expect(ctrl.error).toBe("");

  // Closing under strict cx succeeds cleanly, closes modal, leaves no error.
  const closeCx = makeStrictCx();
  const p = ctrl.closeOnly(closeCx.cx);
  closeCx.expire();
  await p;
  await closeCx.flush();
  expect(ctrl.error).toBe("");
  expect(ctrl.busy).toBe(false);
  expect(closed).toBe(1);
});

test("close dialog: git cherry already-merged commits disable Merge button", async () => {
  const overlays: any[] = [];
  let closed = 0;
  const { ctrl } = await buildCloseController(
    closeProps(),
    closeGitMock({
      "status --porcelain": { code: 0, stdout: "", stderr: "" },
      "rev-list --count": { code: 0, stdout: "2\n", stderr: "" },
      "cherry": { code: 0, stdout: "- aaa111\n- bbb222\n", stderr: "" },
    }),
    { overlays, closed: () => closed++ },
  );
  expect(ctrl.diff.hasDiff).toBe(false);
  expect(ctrl.diff.commitCount).toBe(0);
  ctrl.mergeAndClose();
  expect(overlays).toHaveLength(0);
  expect(closed).toBe(0);
});

test("close dialog: an already-deleted worktree folder still cleans up and deletes the branch", async () => {
  const ran: Array<[string, any]> = [];
  const gitLog: string[][] = [];
  let closed = 0;
  const execImpl = async (cmd: string, args: string[], opts?: any) => {
    gitLog.push(args);
    return closeGitMock({
      // rev-parse (repoOf) fails: the folder is gone from disk.
      "rev-parse": { code: 128, stdout: "", stderr: "fatal: not a git repository" },
      // The main repo's worktree list no longer has the checkout.
      "worktree list": { code: 0, stdout: "worktree /repo/herdr2\n", stderr: "" },
      "show-ref --verify --quiet refs/heads/feat/ui": { code: 0, stdout: "", stderr: "" },
      "branch -d": { code: 0, stdout: "", stderr: "" },
    })(cmd, args, opts);
  };
  const { ctrl, cx } = await buildCloseController(
    closeProps({ deleteWorktree: true, deleteBranch: true }),
    execImpl,
    { ran, closed: () => closed++, spacesList: [{ id: "sp-wt1", name: "feat/ui", folder: "/wt/feat-ui", machine: null }] },
  );
  await ctrl.closeOnly(cx);
  expect(closed).toBe(1);
  expect(gitLog.some((a) => a.includes("worktree") && a.includes("remove"))).toBe(false);
  expect(gitLog.some((a) => a.includes("branch") && a.includes("-d"))).toBe(true);
});

test("agents worktree_tree mounts discovered temp worktrees separately and excludes them from batch merge", () => {
  const spMain = { id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null, tabs: [] };
  const spFormal = { id: "sp-wt1", name: "feat-1", folder: "/wt/feat-1", machine: null, tabs: [] };
  const spaceById = new Map([["sp-main", spMain], ["sp-wt1", spFormal]]);
  const built = buildGroupedSpaceTree({
    rest: [
      { address: "t1", space: "sp-main", status: "idle" },
      { address: "t2", space: "sp-wt1", status: "idle" },
    ],
    allSpaces: [spMain, spFormal],
    spaceById,
    allByAddr: new Map(),
    spaceWorktrees: {
      "sp-wt1": { repo: "r1", linked: true, parentSpaceId: "sp-main", mainFolder: "/repo/herdr2", mainName: "herdr2", worktreeFolder: "/wt/feat-1", branch: "feat-1" },
    },
    discoveredWorktrees: {
      r1: [
        { path: "/state/herdr2/default/pair/worktrees/herdr2-wt-sub", branch: "(detached)", detached: true, name: "herdr2-wt-sub", mainFolder: "/repo/herdr2", mainAgentFolder: "/repo/herdr2", mainSpaceId: "sp-main", subAgentAddr: "a_sub", subAgentName: "Codex (a_sub)", hasLiveSub: true, mainAgentAddr: "t1", mainAgentName: "Main", repo: "r1", isTempWorktree: true, category: "temp" },
      ],
    },
    hasRemote: false,
    machineOf: () => null,
    orderComparator: () => () => 0,
  });
  const mainGrp = built.groups.find((g: any) => g.spaceId === "sp-main");
  expect(mainGrp.worktrees.map((w: any) => ({ isTemp: Boolean(w.isTempWorktree), label: w.label }))).toEqual([
    { isTemp: false, label: "feat-1" },
    { isTemp: true, label: "herdr2-wt-sub" },
  ]);
  const tempNode = mainGrp.worktrees.find((w: any) => w.isTempWorktree);
  expect(tempNode.subAgentName).toBe("Codex (a_sub)");
  expect(tempNode.worktreeName).toBe("herdr2-wt-sub");
  expect(tempNode.hasLiveSub).toBe(true);
  const summary = summarizeGroupWorktreeMerge(mainGrp);
  expect(summary?.total).toBe(1);
  const batch = buildWorktreeBatchMergeOverlaySpec(mainGrp, { spaceById });
  expect(batch?.props.worktrees).toHaveLength(1);
  expect(batch?.props.worktrees[0].worktreeFolder).toBe("/wt/feat-1");
});

test("close dialog: the busy state blocks Esc, Cancel, the × and Merge & Close", async () => {
  const overlays: any[] = [];
  let closed = 0;
  const { ctrl } = await buildCloseController(closeProps(), closeGitMock(), { overlays, closed: () => closed++ });
  ctrl.busy = true;
  ctrl.close();
  ctrl.mergeAndClose();
  expect(closed).toBe(0);
  expect(overlays).toHaveLength(0);
  ctrl.busy = false;
  ctrl.close();
  expect(closed).toBe(1);
});
