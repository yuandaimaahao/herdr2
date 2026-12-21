// Discovered formal + Pair temp worktree categorization and sidebar wiring tests.
import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { base, isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, ScrollKeep } from "../defaults/mods/spaces/list_model.js";
import { mergeWorktreeRows, parseWorktreeListPorcelain, probeMergeStatus, virtualWorktreeRow } from "../defaults/mods/spaces/worktree_discovery.js";
import { closeSpaceEntry, openDiscoveredWorktreeClose, renderSpaceCloseButton } from "../defaults/mods/spaces/close_helper.js";
import {
  FOLDED_SPACES_KEY,
  filterFoldedWorkspaceRows,
  isFoldedActiveParent,
  loadFoldedSpaces,
  renderSpaceFoldToggle,
  saveFoldedSpaces,
  toggleFoldedSpace,
} from "../defaults/mods/spaces/fold_helper.js";
import {
  buildAndPublishDiscoveredWorktrees,
  enrichDiscoveredWorktrees,
  focusTempWorktree,
  groupDiscoveredWorktreesByCategory,
  parsePairWorktreesJson,
  refreshPairWorktreesCache,
  renderWorktreeCategoryRow,
  tempWorktreeSubLabel,
  formatTempWorktreeTooltip,
} from "../defaults/mods/spaces/temp_worktrees.js";

const source = (await readFile(new URL("../defaults/mods/spaces/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Spaces", "class Spaces").replace(/^export /gm, "");

type Space = { id: string; name?: string; folder: string; machine?: string | null; active?: boolean; tabs?: { id: string; panes: number }[] };

function findNodeById(node: any, id: string): any {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const hit = findNodeById(child, id);
    if (hit) return hit;
  }
  return null;
}

function harness(
  snapshot: Space[],
  execGit: (...args: any[]) => Promise<unknown>,
  h2Impl?: (...args: any[]) => Promise<unknown>,
  storage = new Map<string, string>(),
) {
  const tasks: Promise<unknown>[] = [];
  const availability = [{ name: null as string | null, layout: "ready" }];
  const moves: { id: string; index: number }[] = [];
  const runs: Array<[string, any]> = [];
  const overlays: any[] = [];
  const sharedMap: Record<string, unknown> = {};
  const env = { layout: null as unknown, panes: [] as any[], terminals: [] as any[], agents: [] as any[] };
  const ScrollHandle = { new: () => ({ calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); }, on_scroll() { return true; } }) };
  const theme = () => new Proxy({}, { get: () => "#000000" });
  const makeEl = () => {
    const node: any = { id: "", children: [], handlers: {} };
    const el: any = new Proxy(node, { get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        if (method === "id") node.id = args[0];
        if (String(method).startsWith("on_")) node.handlers[String(method)] = args.at(-1);
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        if (method === "children") node.children.push(...args[0].map((c: any) => c?.node ?? c));
        if (method === "when" && args[0]) args[1](el);
        return el;
      };
    } });
    return el;
  };
  const Spaces = new Function(
    "View", "hc", "h2", "localStorage", "spaces", "panes", "terminals", "agents", "run", "openOverlay",
    "v_flex", "h_flex", "div", "svg", "shared", "machines", "exec", "window", "watchFolder",
    "ScrollHandle", "theme", "layout", "setShared", "ScrollKeep",
    "isManagedWorkerWorktreePath", "managedWorkerSpaces", "place", "where", "base",
    "closeSpaceEntry", "openDiscoveredWorktreeClose", "renderSpaceCloseButton", "parseWorktreeListPorcelain", "mergeWorktreeRows", "probeMergeStatus",
    "buildAndPublishDiscoveredWorktrees", "focusTempWorktree", "refreshPairWorktreesCache", "renderWorktreeCategoryRow", "tempWorktreeSubLabel", "formatTempWorktreeTooltip",
    "filterFoldedWorkspaceRows", "isFoldedActiveParent", "loadFoldedSpaces", "renderSpaceFoldToggle", "toggleFoldedSpace",
    `${source}; return Spaces;`,
  )(
    class {}, async () => ({ code: 0, stdout: "{}", stderr: "" }),
    h2Impl ?? (async () => ({ code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" })),
    { setItem(k: string, v: string) { storage.set(k, v); }, getItem: (k: string) => storage.get(k) ?? null },
    () => snapshot, () => env.panes, () => env.terminals, () => env.agents,
    (name: string, args: any) => { runs.push([name, args]); if (name === "space.move") moves.push(args); },
    (spec: any) => overlays.push(spec),
    ...Array(4).fill(() => makeEl()), (k: string) => sharedMap[k] ?? null, () => availability, execGit,
    () => ({ active: true }), () => new Promise(() => {}), ScrollHandle, theme, () => env.layout,
    (k: string, v: unknown) => { sharedMap[k] = v; }, ScrollKeep,
    isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, base,
    closeSpaceEntry, openDiscoveredWorktreeClose, renderSpaceCloseButton, parseWorktreeListPorcelain, mergeWorktreeRows, probeMergeStatus,
    buildAndPublishDiscoveredWorktrees, focusTempWorktree, refreshPairWorktreesCache, renderWorktreeCategoryRow, tempWorktreeSubLabel, formatTempWorktreeTooltip,
    filterFoldedWorkspaceRows, isFoldedActiveParent, loadFoldedSpaces, renderSpaceFoldToggle, toggleFoldedSpace,
  );
  const view = new Spaces();
  view.reconnecting = {};
  view.folded = new Set(["cloud"]);
  view.refreshMachines = () => {};
  view.keep = new ScrollKeep();
  const cx = { timer: { every() {} }, notify() {}, spawn(fn: (cx: unknown) => Promise<unknown>) { tasks.push(fn(cx)); } };
  return { view, tasks, cx, moves, runs, overlays, env, sharedMap, storage };
}

test("parsePairWorktreesJson discards bulky uncovered arrays and enriches temp worktree bindings", () => {
  const parsed = parsePairWorktreesJson(JSON.stringify({
    entries: [{
      path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1",
      kind: "active",
      state: "worker_live",
      mainAddr: "t9c",
      subAddr: "a_sub",
      owner: "/state/sessions/main-wt",
      base: "abc123",
      uncovered: Array.from({ length: 100 }, (_, i) => ({ path: `big/${i}` })),
      recoveryRefs: ["refs/pair/1"],
      fingerprint: "huge-fp",
    }],
  }));
  expect(parsed).toHaveLength(1);
  expect((parsed[0] as any).uncovered).toBeUndefined();
  expect((parsed[0] as any).recoveryRefs).toBeUndefined();
  expect((parsed[0] as any).fingerprint).toBeUndefined();
  expect(parsed[0].owner).toBe("/state/sessions/main-wt");

  const [enriched] = enrichDiscoveredWorktrees(
    [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", branch: "(detached)", detached: true, name: "herdr2-wt-1", mainFolder: "/repo/herdr2", category: "temp", isTempWorktree: true }],
    {
      pairEntries: parsed,
      agentsList: [
        { address: "a_sub", acp: true, status: "working", title: "Gemini Sub" },
        { address: "t9c", space: "sp-main", status: "idle", title: "Main" },
      ],
      terminalsList: [
        { address: "a_sub", state: "live", acp: true, cwd: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", labels: { "pair.role": "sub", "pair.main": "t9c" } },
      ],
      spacesList: [{ id: "sp-main", name: "main-wt", folder: "/state/sessions/main-wt", machine: null }],
    },
  );
  expect(enriched.mainAgentFolder).toBe("/state/sessions/main-wt");
  expect(enriched.subAgentAddr).toBe("a_sub");
  expect(enriched.hasLiveSub).toBe(true);

  const runs: Array<[string, any]> = [];
  focusTempWorktree(enriched, { run: (c: string, a: any) => runs.push([c, a]), openOverlay: () => {} });
  expect(runs).toEqual([["agent.focus", { terminal: "a_sub" }]]);
});

test("parseWorktreeListPorcelain classifies formal worktrees and Pair/Drove temp worktrees separately", () => {
  const porcelain = [
    "worktree /work/herdr2\nHEAD aaa\nbranch refs/heads/main",
    "worktree /state/herdr2/default/pair/worktrees/herdr2-wt-123-abc\nHEAD bbb\nbranch refs/heads/herdr2/task/dp_1",
    "worktree /state/herdr2/default/pair/explore/herdr2-wt-456-def\nHEAD bbb\ndetached",
    "worktree /state/herdr2/default/drove/worktrees/run1/herdr2-wt-789\nHEAD bbb\nbranch refs/heads/drove/1",
    "worktree /tmp/repo.worktrees/drove-worker-2\nHEAD bbb\nbranch refs/heads/drove/2",
    "worktree /state/herdr2/default/worktrees/sessions/herdr2-bug-repair\nHEAD ccc\nbranch refs/heads/bug-repair",
    "worktree /state/herdr2/default/worktrees/sessions/herdr2-pair\nHEAD ddd\nbranch refs/heads/pair",
    "worktree /wt/detached-exp\nHEAD eee\ndetached",
    "worktree /wt/gone-prunable\nHEAD fff\nbranch refs/heads/stale\nprunable gitdir file points to non-existent location",
    "worktree /wt/bare-repo\nbare",
  ].join("\n\n");

  const entries = parseWorktreeListPorcelain(porcelain, {
    mainFolder: "/work/herdr2",
    repo: JSON.stringify([null, "/work/herdr2/.git"]),
    machine: null,
  });
  expect(entries.map((e) => ({ name: e.name, branch: e.branch, detached: e.detached, category: e.category, isTempWorktree: e.isTempWorktree }))).toEqual([
    { name: "herdr2-wt-123-abc", branch: "herdr2/task/dp_1", detached: false, category: "temp", isTempWorktree: true },
    { name: "herdr2-wt-456-def", branch: "(detached)", detached: true, category: "temp", isTempWorktree: true },
    { name: "herdr2-wt-789", branch: "drove/1", detached: false, category: "temp", isTempWorktree: true },
    { name: "drove-worker-2", branch: "drove/2", detached: false, category: "temp", isTempWorktree: true },
    { name: "herdr2-bug-repair", branch: "bug-repair", detached: false, category: "formal", isTempWorktree: false },
    { name: "herdr2-pair", branch: "pair", detached: false, category: "formal", isTempWorktree: false },
    { name: "detached-exp", branch: "(detached)", detached: true, category: "formal", isTempWorktree: false },
  ]);
});

test("mergeWorktreeRows deduplicates open spaces, nests discovered worktrees, and preserves sibling worktrees without main", () => {
  const repo = JSON.stringify([null, "/work/herdr2/.git"]);
  const mainSpace = { id: "sp-main", name: "herdr2", folder: "/work/herdr2", machine: null, active: false, tabs: [] };
  const openWtSpace = { id: "sp-wt1", name: "herdr2-bug-repair", folder: "/state/sessions/herdr2-bug-repair", machine: null, active: false, tabs: [] };
  const extraByRepo = {
    [repo]: [
      { path: "/state/sessions/herdr2-bug-repair", branch: "bug-repair", detached: false, name: "herdr2-bug-repair", mainFolder: "/work/herdr2", repo, machine: null },
      { path: "/state/sessions/herdr2-pair", branch: "pair", detached: false, name: "herdr2-pair", mainFolder: "/work/herdr2", repo, machine: null },
      { path: "/wt/feature-a", branch: "feature-a", detached: false, name: "feature-a", mainFolder: "/work/herdr2", repo, machine: null },
    ],
  };

  const listWithMain = [
    { w: mainSpace, i: 0, g: { repo, linked: false, top: "/work/herdr2", mainFolder: "/work/herdr2", name: "herdr2", branch: "main" } },
    { w: openWtSpace, i: 1, g: { repo, linked: true, top: "/state/sessions/herdr2-bug-repair", mainFolder: "/work/herdr2", name: "herdr2", branch: "bug-repair" } },
  ];
  const mergedWithMain = mergeWorktreeRows(listWithMain, new Map([[repo, mainSpace]]), extraByRepo, []);
  expect(mergedWithMain.map((r) => ({ id: r.w.id, virtual: Boolean(r.virtual), tree: r.tree }))).toEqual([
    { id: "sp-main", virtual: false, tree: null },
    { id: "sp-wt1", virtual: false, tree: "├─" },
    { id: "wt:local:/wt/feature-a", virtual: true, tree: "├─" },
    { id: "wt:local:/state/sessions/herdr2-pair", virtual: true, tree: "└─" },
  ]);

  const listWithoutMain = [listWithMain[1]];
  const mergedWithoutMain = mergeWorktreeRows(listWithoutMain, new Map(), extraByRepo, []);
  expect(mergedWithoutMain.map((r) => ({ id: r.w.id, virtual: Boolean(r.virtual), tree: r.tree }))).toEqual([
    { id: "sp-wt1", virtual: false, tree: null },
    { id: "wt:local:/wt/feature-a", virtual: true, tree: "├─" },
    { id: "wt:local:/state/sessions/herdr2-pair", virtual: true, tree: "└─" },
  ]);
});

test("Spaces discovers both formal and temp worktrees in two categories, keeps space.move clean, and wires click + close dialog", async () => {
  const repo = JSON.stringify([null, "/work/herdr2/.git"]);
  let worktreeListCalls = 0;
  const execGit = async (_cmd: string, args: string[], opts?: { cwd?: string }) => {
    if (opts?.cwd === "/work/other") return { code: 128, stdout: "", stderr: "fatal: not a git repository" };
    if (args.includes("--show-toplevel")) return { code: 0, stdout: "/work/herdr2\n", stderr: "" };
    if (args.includes("--git-common-dir")) return { code: 0, stdout: "/work/herdr2/.git\n", stderr: "" };
    if (args[0] === "symbolic-ref") return { code: 0, stdout: "refs/heads/main\n", stderr: "" };
    if (args[0] === "rev-list") return { code: 0, stdout: "0\t0\n", stderr: "" };
    if (args[0] === "worktree" && args[1] === "list") {
      worktreeListCalls += 1;
      return {
        code: 0,
        stdout: [
          "worktree /work/herdr2\nHEAD aaa\nbranch refs/heads/main",
          "worktree /state/herdr2/default/pair/worktrees/herdr2-wt-999-sub\nHEAD bbb\nbranch refs/heads/herdr2/task/dp_sub",
          "worktree /state/herdr2/default/worktrees/sessions/herdr2-pair\nHEAD ccc\nbranch refs/heads/pair",
        ].join("\n\n"),
        stderr: "",
      };
    }
    return { code: 1, stdout: "", stderr: "" };
  };
  const snap: Space[] = [
    { id: "sp-main", name: "herdr2", folder: "/work/herdr2", machine: null, active: false, tabs: [] },
    { id: "sp-bottom", name: "other", folder: "/work/other", machine: null, active: true, tabs: [] },
  ];
  const h = harness(snap, execGit);
  Object.assign(h.view, {
    git: {}, checked: {}, unsure: new Set(), pending: new Set(), busy: {}, ready: {}, at: {},
    watching: new Map(), shown: new Set(snap.map((s) => s.id)), born: {}, repoWorktrees: {}, machines: [],
    scroll: { calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); }, on_scroll() { return true; } },
  });
  h.view.watch = () => {};

  const mainKey = JSON.stringify([null, "/work/herdr2"]);
  h.view.refreshGit(new Set([mainKey]), h.cx);
  await Promise.all(h.tasks);
  expect(worktreeListCalls).toBe(1);
  expect(h.view.repoWorktrees[repo].map((w: any) => ({ name: w.name, category: w.category }))).toEqual([
    { name: "herdr2-wt-999-sub", category: "temp" },
    { name: "herdr2-pair", category: "formal" },
  ]);

  const rendered = h.view.render();
  expect(h.moves).toEqual([]);
  expect(h.view.activeAt).toBe(5);
  expect(h.view.scroll.calls).toEqual([5]);
  expect(findNodeById(rendered.node, `wt-cat:${repo}:formal`)).not.toBeNull();
  expect(findNodeById(rendered.node, `wt-cat:${repo}:temp`)).not.toBeNull();
  expect(h.sharedMap["space.discoveredWorktrees"]).toBeTruthy();

  const virtualId = "wt:local:/state/herdr2/default/worktrees/sessions/herdr2-pair";
  const wtRow = findNodeById(rendered.node, `space-${virtualId}`);
  const tempId = "wt:temp:local:/state/herdr2/default/pair/worktrees/herdr2-wt-999-sub";
  const tempRow = findNodeById(rendered.node, `space-${tempId}`);
  expect(wtRow).not.toBeNull();
  expect(tempRow).not.toBeNull();

  wtRow.handlers.on_click();
  expect(h.runs).toContainEqual(["space.new", { folder: "/state/herdr2/default/worktrees/sessions/herdr2-pair", machine: "" }]);

  h.runs.length = 0;
  h.overlays.length = 0;
  tempRow.handlers.on_click();
  expect(h.runs.some(([cmd]) => cmd === "space.new")).toBe(false);
  expect(h.overlays).toHaveLength(1);
  expect(h.overlays[0].props.isTempWorktree).toBe(true);
  h.overlays.length = 0;

  h.view.hoveredSpace = virtualId;
  const closeBtn = findNodeById(h.view.render().node, `space-close-${virtualId}`);
  expect(closeBtn).not.toBeNull();
  closeBtn.handlers.on_click({}, { stop_propagation() {}, notify() {} });
  expect(h.overlays).toHaveLength(1);
  expect(h.overlays[0]).toMatchObject({
    mod: "worktree",
    kind: "dialog",
    props: {
      action: "close",
      worktreeName: "herdr2-pair",
      worktreeBranch: "pair",
      mainSpaceId: "sp-main",
      deleteWorktree: true,
      deleteBranch: true,
    },
  });

  h.view._spaceIds = new Set(["sp-main", "sp-bottom", "sp-closed-wt"]);
  h.tasks.length = 0;
  h.view.checkNew(h.cx);
  await Promise.all(h.tasks);
  expect(worktreeListCalls).toBe(2);

  h.env.layout = { id: "sidebar", size: { px: 60 } };
  h.view.render();
  expect(h.view.activeAt).toBe(1);
});

test("remote repo category headers stay under their remote machine group and never leak into local", () => {
  const remoteRepo = JSON.stringify(["ubuntu-p2p", "/home/dev/herdr2/.git"]);
  const localHome: Space = { id: "sp-home", name: "~", folder: "/home/tester", machine: null, active: true, tabs: [] };
  const remoteMain: Space = { id: "sp-remote-main", name: "herdr2", folder: "/home/dev/herdr2", machine: "ubuntu-p2p", active: false, tabs: [] };
  const h = harness([localHome, remoteMain], async () => ({ code: 1, stdout: "", stderr: "" }));
  Object.assign(h.view, {
    git: {
      [JSON.stringify(["ubuntu-p2p", "/home/dev/herdr2"])]: {
        name: "herdr2",
        branch: "main",
        ahead: 0,
        behind: 0,
        top: "/home/dev/herdr2",
        mainFolder: "/home/dev/herdr2",
        repo: remoteRepo,
        linked: false,
      },
    },
    checked: {},
    unsure: new Set(),
    pending: new Set(),
    busy: {},
    ready: {},
    at: {},
    watching: new Map(),
    shown: new Set(["sp-home", "sp-remote-main"]),
    born: {},
    folded: new Set(),
    machines: [{ name: "ubuntu-p2p", state: "connected", layout: "ready" }],
    repoWorktrees: {
      [remoteRepo]: [
        { path: "/home/dev/.local/state/herdr2/default/worktrees/sessions/herdr2-feat", branch: "feat", detached: false, name: "herdr2-feat", mainFolder: "/home/dev/herdr2", repo: remoteRepo, machine: "ubuntu-p2p", category: "formal", isTempWorktree: false },
        { path: "/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1", branch: "herdr2/task/dp_1", detached: false, name: "herdr2-wt-1", mainFolder: "/home/dev/herdr2", repo: remoteRepo, machine: "ubuntu-p2p", category: "temp", isTempWorktree: true },
      ],
    },
    scroll: { calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); }, on_scroll() { return true; } },
  });

  const ordered = h.view.ordered();
  const formalHeader = ordered.find((r: any) => r.categoryHeader && r.category === "formal");
  const tempHeader = ordered.find((r: any) => r.categoryHeader && r.category === "temp");
  expect(formalHeader?.w.machine).toBe("ubuntu-p2p");
  expect(tempHeader?.w.machine).toBe("ubuntu-p2p");

  const rendered = h.view.render();
  const listNode = findNodeById(rendered.node, "spaces-list");
  const ids = (listNode?.children ?? []).map((c: any) => c?.id);
  expect(ids).toEqual([
    "machine-local",
    "space-sp-home",
    "machine-ubuntu-p2p",
    "space-sp-remote-main",
    `wt-cat:${remoteRepo}:formal`,
    "space-wt:ubuntu-p2p:/home/dev/.local/state/herdr2/default/worktrees/sessions/herdr2-feat",
    `wt-cat:${remoteRepo}:temp`,
    "space-wt:temp:ubuntu-p2p:/home/dev/.local/state/herdr2/default/pair/worktrees/herdr2-wt-1",
  ]);

  // Folding the remote machine hides the repo, category headers, and worktrees cleanly.
  h.view.folded = new Set(["ubuntu-p2p"]);
  const foldedList = findNodeById(h.view.render().node, "spaces-list");
  expect((foldedList?.children ?? []).map((c: any) => c?.id)).toEqual([
    "machine-local",
    "space-sp-home",
    "machine-ubuntu-p2p",
  ]);
});

test("multi-machine identical repo paths and bare keys never collide on wt-cat IDs or mix machines", () => {
  const machines = [null, "ubuntu-p2p", "wsl"] as const;
  const spacesList: Space[] = [];
  const gitMap: Record<string, any> = {};
  const repoWorktrees: Record<string, any[]> = {};

  for (const m of machines) {
    const tag = m ?? "local";
    const repo = JSON.stringify([m, "/work/herdr2/.git"]);
    spacesList.push({ id: `sp-${tag}`, name: "herdr2", folder: "/work/herdr2", machine: m, active: m === null, tabs: [] });
    gitMap[JSON.stringify([m, "/work/herdr2"])] = {
      name: "herdr2",
      branch: "main",
      ahead: 0,
      behind: 0,
      top: "/work/herdr2",
      mainFolder: "/work/herdr2",
      repo,
      linked: false,
    };
    repoWorktrees[repo] = [
      { path: "/wt/formal-a", branch: "formal-a", detached: false, name: "formal-a", mainFolder: "/work/herdr2", repo, machine: m, category: "formal", isTempWorktree: false },
      { path: "/state/herdr2/default/pair/worktrees/herdr2-wt-sub", branch: "task/1", detached: false, name: "herdr2-wt-sub", mainFolder: "/work/herdr2", repo, machine: m, category: "temp", isTempWorktree: true },
    ];
  }

  const h = harness(spacesList, async () => ({ code: 1, stdout: "", stderr: "" }));
  Object.assign(h.view, {
    git: gitMap,
    checked: {},
    unsure: new Set(),
    pending: new Set(),
    busy: {},
    ready: {},
    at: {},
    watching: new Map(),
    shown: new Set(spacesList.map((s) => s.id)),
    born: {},
    folded: new Set(),
    machines: [
      { name: "ubuntu-p2p", state: "connected", layout: "ready" },
      { name: "wsl", state: "connected", layout: "ready" },
    ],
    repoWorktrees,
    scroll: { calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); }, on_scroll() { return true; } },
  });

  const listNode = findNodeById(h.view.render().node, "spaces-list");
  const ids = (listNode?.children ?? []).map((c: any) => c?.id);
  const expected = [null, "ubuntu-p2p", "wsl"].flatMap((m) => {
    const tag = m ?? "local";
    const repo = JSON.stringify([m, "/work/herdr2/.git"]);
    return [
      `machine-${tag}`,
      `space-sp-${tag}`,
      `wt-cat:${repo}:formal`,
      `space-wt:${tag}:/wt/formal-a`,
      `wt-cat:${repo}:temp`,
      `space-wt:temp:${tag}:/state/herdr2/default/pair/worktrees/herdr2-wt-sub`,
    ];
  });
  expect(ids).toEqual(expected);
  expect(new Set(ids).size).toBe(ids.length);

  // Bare repoKey fallback also derives machine and avoids wt-cat collisions across machines.
  const localBare = groupDiscoveredWorktreesByCategory("herdr2", [
    { w: { id: "a", machine: null }, wt: { isTempWorktree: false } },
    { w: { id: "b", machine: null }, wt: { isTempWorktree: true } },
  ]);
  const remoteBare = groupDiscoveredWorktreesByCategory("herdr2", [
    { w: { id: "c", machine: "ubuntu-p2p" }, wt: { isTempWorktree: false } },
    { w: { id: "d", machine: "ubuntu-p2p" }, wt: { isTempWorktree: true } },
  ]);
  const wslBare = groupDiscoveredWorktreesByCategory("herdr2", [
    { w: { id: "e", machine: "wsl" }, wt: { isTempWorktree: false } },
    { w: { id: "f", machine: "wsl" }, wt: { isTempWorktree: true } },
  ]);
  expect(localBare[0].w.machine).toBeNull();
  expect(remoteBare[0].w.machine).toBe("ubuntu-p2p");
  expect(wslBare[0].w.machine).toBe("wsl");
  const bareCatIds = [...localBare, ...remoteBare, ...wslBare].filter((r) => r.categoryHeader).map((r) => r.w.id);
  expect(new Set(bareCatIds).size).toBe(bareCatIds.length);
  expect(bareCatIds).toEqual([
    "wt-cat:herdr2:formal",
    "wt-cat:herdr2:temp",
    "wt-cat:ubuntu-p2p:herdr2:formal",
    "wt-cat:ubuntu-p2p:herdr2:temp",
    "wt-cat:wsl:herdr2:formal",
    "wt-cat:wsl:herdr2:temp",
  ]);
});

test("enrichDiscoveredWorktrees does not bind local pair entries to a remote worktree at the same path", () => {
  const [remoteWt] = enrichDiscoveredWorktrees(
    [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", branch: "task/1", detached: false, name: "herdr2-wt-1", mainFolder: "/work/herdr2", machine: "ubuntu-p2p", category: "temp", isTempWorktree: true }],
    {
      pairEntries: [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", kind: "active", state: "worker_live", mainAddr: "t9c", subAddr: "a_local", owner: "/local/owner", machine: null }],
      agentsList: [{ address: "a_local", acp: true, status: "working", title: "Local Sub" }],
      terminalsList: [],
      spacesList: [],
    },
  );
  expect(remoteWt.subAgentAddr).toBeNull();
  expect(remoteWt.mainAgentAddr).toBeNull();
});

test("fold_helper loads, saves, toggles, and filters per-workspace fold state safely", () => {
  const backing = new Map<string, string>();
  const storage = {
    getItem: (k: string) => backing.get(k) ?? null,
    setItem: (k: string, v: string) => { backing.set(k, v); },
  };
  storage.setItem(FOLDED_SPACES_KEY, "not-json");
  expect([...loadFoldedSpaces(storage)]).toEqual([]);
  storage.setItem(FOLDED_SPACES_KEY, JSON.stringify({ bad: true }));
  expect([...loadFoldedSpaces(storage)]).toEqual([]);
  storage.setItem(FOLDED_SPACES_KEY, JSON.stringify(["s1", "", 42, null, "remote-s1"]));
  const loaded = loadFoldedSpaces(storage);
  expect([...loaded]).toEqual(["s1", "remote-s1"]);

  // Defensive initialization when foldedSpaces is undefined (tests that skip init()).
  const fresh = toggleFoldedSpace(undefined, "sp-a", storage);
  expect([...fresh]).toEqual(["sp-a"]);
  expect(JSON.parse(storage.getItem(FOLDED_SPACES_KEY)!)).toEqual(["sp-a"]);
  toggleFoldedSpace(fresh, "sp-a", storage);
  expect([...fresh]).toEqual([]);
  expect(JSON.parse(storage.getItem(FOLDED_SPACES_KEY)!)).toEqual([]);

  saveFoldedSpaces(storage, new Set(["parent"]));
  const rows = [
    { w: { id: "parent", active: false }, childCount: 2, hasActiveChild: true },
    { w: { id: "wt-cat:r:formal" }, categoryHeader: true, parentSpaceId: "parent" },
    { w: { id: "child-1", active: true }, parentSpaceId: "parent" },
    { w: { id: "sibling", active: false }, childCount: 0, hasActiveChild: false },
  ];
  const filtered = filterFoldedWorkspaceRows(rows, loadFoldedSpaces(storage));
  expect(filtered.map((r) => r.w.id)).toEqual(["parent", "sibling"]);
  expect(isFoldedActiveParent(rows[0], loadFoldedSpaces(storage), false)).toBe(true);
  expect(isFoldedActiveParent(rows[0], loadFoldedSpaces(storage), true)).toBe(false);
  expect(isFoldedActiveParent(rows[3], loadFoldedSpaces(storage), false)).toBe(false);
});

test("per-workspace collapse hides worktree children/categories, keeps ordering clean, persists spaces.folded, and isolates clicks", () => {
  const repoKey = JSON.stringify([null, "/work/repo/.git"]);
  const remoteRepoKey = JSON.stringify(["ubuntu", "/remote/repo/.git"]);
  const snapshot: Space[] = [
    { id: "main", name: "repo", folder: "/work/repo", machine: null, active: false, tabs: [] },
    { id: "wt-open", name: "feat-a", folder: "/work/wt-open", machine: null, active: true, tabs: [] },
    { id: "leaf", name: "notes", folder: "/work/notes", machine: null, active: false, tabs: [] },
    { id: "r-main", name: "remote-repo", folder: "/remote/repo", machine: "ubuntu", active: false, tabs: [] },
    { id: "r-wt", name: "remote-feat", folder: "/remote/wt-1", machine: "ubuntu", active: false, tabs: [] },
  ];
  const h = harness(snapshot, async () => ({ code: 0, stdout: "", stderr: "" }));
  h.view.folded = new Set();
  h.view.init({}, h.cx);
  h.view.git = {
    [JSON.stringify([null, "/work/repo"])]: { name: "repo", top: "/work/repo", mainFolder: "/work/repo", branch: "main", ahead: 0, behind: 0, repo: repoKey, linked: false },
    [JSON.stringify([null, "/work/wt-open"])]: { name: "repo", top: "/work/wt-open", mainFolder: "/work/repo", branch: "feat-a", ahead: 0, behind: 0, repo: repoKey, linked: true },
    [JSON.stringify(["ubuntu", "/remote/repo"])]: { name: "remote-repo", top: "/remote/repo", mainFolder: "/remote/repo", branch: "main", ahead: 0, behind: 0, repo: remoteRepoKey, linked: false },
    [JSON.stringify(["ubuntu", "/remote/wt-1"])]: { name: "remote-repo", top: "/remote/wt-1", mainFolder: "/remote/repo", branch: "remote-feat", ahead: 0, behind: 0, repo: remoteRepoKey, linked: true },
  };
  h.view.repoWorktrees = {
    [repoKey]: [
      { path: "/work/wt-formal", branch: "wt-formal", detached: false, name: "wt-formal", mainFolder: "/work/repo", repo: repoKey, machine: null, category: "formal", isTempWorktree: false },
      { path: "/state/herdr2/default/pair/worktrees/herdr2-wt-sub", branch: "pair/sub", detached: false, name: "herdr2-wt-sub", mainFolder: "/work/repo", repo: repoKey, machine: null, category: "temp", isTempWorktree: true },
    ],
  };

  // Expanded: fold toggles exist only on parents with children (main, r-main), not on leaf or children or category headers.
  let tree = h.view.render().node;
  const list = findNodeById(tree, "spaces-list");
  expect(findNodeById(list, "space-fold-main")).not.toBeNull();
  expect(findNodeById(list, "space-fold-r-main")).not.toBeNull();
  expect(findNodeById(list, "space-fold-leaf")).toBeNull();
  expect(findNodeById(list, "space-fold-wt-open")).toBeNull();
  expect(findNodeById(list, `wt-cat:${repoKey}:formal`)).not.toBeNull();
  expect(findNodeById(list, `wt-cat:${repoKey}:temp`)).not.toBeNull();
  // Active child row (wt-open) is visible -> activeAt points at its row inside local group (header=0, main=1, cat-formal=2, wt-open=3).
  expect(h.view.activeAt).toBe(3);

  // Clicking space-fold-main stops propagation for mousedown/mouseup/click and never triggers select/drag.
  const foldBtn = findNodeById(list, "space-fold-main");
  const stopped: string[] = [];
  const makeEvt = (label: string) => ({ stop_propagation: () => stopped.push(label) });
  foldBtn.handlers.on_mouse_down({}, makeEvt("down"));
  foldBtn.handlers.on_mouse_up({}, makeEvt("up"));
  foldBtn.handlers.on_click({}, makeEvt("click"));
  expect(stopped).toEqual(["down", "up", "click"]);
  expect(h.view.drag).toBeNull();
  expect(h.view.pressed).toBeNull();
  expect(h.runs.filter(([cmd]) => cmd === "space.select")).toEqual([]);
  expect(JSON.parse(h.storage.get(FOLDED_SPACES_KEY)!)).toEqual(["main"]);

  // Collapsed: local children & categories are hidden; sibling and remote worktree stay visible; no bogus space.move.
  tree = h.view.render().node;
  const foldedList = findNodeById(tree, "spaces-list");
  expect(findNodeById(foldedList, "space-wt-open")).toBeNull();
  expect(findNodeById(foldedList, `space-wt:local:/work/wt-formal`)).toBeNull();
  expect(findNodeById(foldedList, `space-wt:temp:local:/state/herdr2/default/pair/worktrees/herdr2-wt-sub`)).toBeNull();
  expect(findNodeById(foldedList, `wt-cat:${repoKey}:formal`)).toBeNull();
  expect(findNodeById(foldedList, `wt-cat:${repoKey}:temp`)).toBeNull();
  expect(findNodeById(foldedList, "space-leaf")).not.toBeNull();
  expect(findNodeById(foldedList, "space-r-wt")).not.toBeNull();
  // Active child is inside folded parent `main` -> activeAt points to `main` (header=0, main=1).
  expect(h.view.activeAt).toBe(1);
  expect(h.moves).toEqual([]);

  // Single-machine activeAt also resolves to the folded parent.
  const singleH = harness(snapshot.slice(0, 3), async () => ({ code: 0, stdout: "", stderr: "" }), undefined, new Map([[FOLDED_SPACES_KEY, JSON.stringify(["main"])]]));
  singleH.view.init({}, singleH.cx);
  singleH.view.git = {
    [JSON.stringify([null, "/work/repo"])]: h.view.git[JSON.stringify([null, "/work/repo"])],
    [JSON.stringify([null, "/work/wt-open"])]: h.view.git[JSON.stringify([null, "/work/wt-open"])],
  };
  singleH.view.render();
  expect(singleH.view.activeAt).toBe(0);
  // Persisted fold id is retained even if a remote machine is temporarily absent.
  h.view.foldedSpaces.add("offline-remote-sp");
  h.view.render();
  expect(h.view.foldedSpaces.has("offline-remote-sp")).toBe(true);

  // Narrow rail mode still exposes all real workspaces even when parent is folded.
  h.env.layout = { id: "sidebar", size: { px: 100 } };
  const railList = findNodeById(h.view.render().node, "spaces-list");
  expect(findNodeById(railList, "space-main")).not.toBeNull();
  expect(findNodeById(railList, "space-wt-open")).not.toBeNull();
  expect(findNodeById(railList, "space-fold-main")).toBeNull();

  // Clicking again in expanded mode expands and clears persistence.
  h.env.layout = { id: "sidebar", size: { px: 240 } };
  const reopenBtn = findNodeById(h.view.render().node, "space-fold-main");
  reopenBtn.handlers.on_click({}, makeEvt("click-open"));
  expect(h.view.foldedSpaces.has("main")).toBe(false);
  expect(findNodeById(h.view.render().node, "space-wt-open")).not.toBeNull();
});

test("renderSpaceFoldToggle displays count + accent highlight when folded with active child, and stays inert when floating", () => {
  const captured: any[] = [];
  const makeEl = () => {
    const node: any = { id: "", children: [], handlers: {}, calls: [] as any[] };
    const el: any = new Proxy(node, { get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        node.calls.push([String(method), args]);
        if (method === "id") node.id = args[0];
        if (String(method).startsWith("on_")) node.handlers[String(method)] = args.at(-1);
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        if (method === "when" && args[0]) args[1](el);
        return el;
      };
    } });
    captured.push(node);
    return el;
  };
  const t = { accent: "#3b82f6", foreground: "#ffffff", dim: "#888888", hover: "#222222" };
  const foldedEl = renderSpaceFoldToggle(makeEl, makeEl, (path: string) => { const n = makeEl(); n.node.calls.push(["svg", [path]]); return n; }, {
    w: { id: "p1", active: false },
    childCount: 3,
    hasActiveChild: true,
    isFolded: true,
    interactive: true,
    t,
    tr: (en: string) => en,
    onToggle: () => {},
  }).node;
  expect(foldedEl.id).toBe("space-fold-p1");
  expect(foldedEl.calls.some(([m, a]: any[]) => m === "text_color" && a[0] === t.accent)).toBe(true);
  expect(foldedEl.calls.some(([m, a]: any[]) => m === "tooltip" && a[0] === "Expand workspace (3)")).toBe(true);
  expect(foldedEl.children.some((c: any) => c.calls?.some(([m, a]: any[]) => m === "child" && a[0] === "3"))).toBe(true);
  expect(foldedEl.children.some((c: any) => c.calls?.some(([m, a]: any[]) => m === "svg" && a[0] === "mods/workspace-chrome/chevron-right.svg"))).toBe(true);
  expect(typeof foldedEl.handlers.on_click).toBe("function");

  const floatingEl = renderSpaceFoldToggle(makeEl, makeEl, (path: string) => { const n = makeEl(); n.node.calls.push(["svg", [path]]); return n; }, {
    w: { id: "p1", active: false },
    childCount: 2,
    hasActiveChild: false,
    isFolded: false,
    interactive: false,
    t,
    tr: (en: string) => en,
    onToggle: () => { throw new Error("floating must not toggle"); },
  }).node;
  expect(floatingEl.handlers.on_click).toBeUndefined();
  expect(floatingEl.handlers.on_mouse_down).toBeUndefined();
  expect(floatingEl.handlers.on_mouse_up).toBeUndefined();
  expect(renderSpaceFoldToggle(makeEl, makeEl, makeEl, { w: { id: "leaf" }, childCount: 0, t, tr: (en: string) => en })).toBeNull();
});

test("virtual temp worktree row uses worktree name as title and exposes sub-agent only when live", () => {
  const [enriched] = enrichDiscoveredWorktrees(
    [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", branch: "herdr2/task/dp_1", detached: false, name: "herdr2-wt-1", mainFolder: "/repo/herdr2", category: "temp", isTempWorktree: true }],
    {
      pairEntries: [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", kind: "active", state: "worker_live", mainAddr: "t9c", subAddr: "a_sub", owner: "/repo/herdr2", machine: null }],
      agentsList: [
        { address: "a_sub", status: "working", title: "Codex Sub" },
        { address: "t9c", space: "sp-main", status: "idle", title: "Main CLI" },
      ],
      terminalsList: [
        { address: "a_sub", state: "live", cwd: "/state/herdr2/default/pair/worktrees/herdr2-wt-1", labels: { "pair.role": "sub", "pair.main": "t9c" } },
        { address: "t9c", state: "live", cwd: "/repo/herdr2", labels: {} },
      ],
      spacesList: [{ id: "sp-main", name: "herdr2", folder: "/repo/herdr2", machine: null }],
    },
  );
  const row = virtualWorktreeRow(enriched, "repo-key");
  expect(row.w.name).toBe("herdr2/task/dp_1");
  expect(row.g.branch).toBe("herdr2/task/dp_1");
  expect(tempWorktreeSubLabel(row.wt)).toContain("Codex Sub");
  const tip = formatTempWorktreeTooltip(row.wt, (en: string) => en);
  expect(tip).toContain("herdr2/task/dp_1");
  expect(tip).toContain("/state/herdr2/default/pair/worktrees/herdr2-wt-1");
  expect(tip).toContain("Codex Sub");
  expect(tip).toContain("Main CLI");

  const detached = virtualWorktreeRow(
    enrichDiscoveredWorktrees(
      [{ path: "/state/herdr2/default/pair/worktrees/herdr2-wt-2", branch: "(detached)", detached: true, name: "herdr2-wt-2", mainFolder: "/repo/herdr2", category: "temp", isTempWorktree: true }],
      {},
    )[0],
    "repo-key",
  );
  expect(detached.w.name).toBe("herdr2-wt-2");
  expect(detached.g.branch).toBe("");
  expect(tempWorktreeSubLabel(detached.wt)).toBe("");
});
