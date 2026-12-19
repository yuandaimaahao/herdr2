// Discovered formal + Pair temp worktree categorization and sidebar wiring tests.
import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { base, isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, ScrollKeep } from "../defaults/mods/spaces/list_model.js";
import { mergeWorktreeRows, parseWorktreeListPorcelain, probeMergeStatus } from "../defaults/mods/spaces/worktree_discovery.js";
import { closeSpaceEntry, openDiscoveredWorktreeClose } from "../defaults/mods/spaces/close_helper.js";
import {
  buildAndPublishDiscoveredWorktrees,
  enrichDiscoveredWorktrees,
  focusTempWorktree,
  parsePairWorktreesJson,
  refreshPairWorktreesCache,
  renderWorktreeCategoryRow,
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

function harness(snapshot: Space[], execGit: (...args: any[]) => Promise<unknown>, h2Impl?: (...args: any[]) => Promise<unknown>) {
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
    "closeSpaceEntry", "openDiscoveredWorktreeClose", "parseWorktreeListPorcelain", "mergeWorktreeRows", "probeMergeStatus",
    "buildAndPublishDiscoveredWorktrees", "focusTempWorktree", "refreshPairWorktreesCache", "renderWorktreeCategoryRow",
    `${source}; return Spaces;`,
  )(
    class {}, async () => ({ code: 0, stdout: "{}", stderr: "" }),
    h2Impl ?? (async () => ({ code: 0, stdout: JSON.stringify({ entries: [] }), stderr: "" })),
    { setItem() {}, getItem: () => null },
    () => snapshot, () => env.panes, () => env.terminals, () => env.agents,
    (name: string, args: any) => { runs.push([name, args]); if (name === "space.move") moves.push(args); },
    (spec: any) => overlays.push(spec),
    ...Array(4).fill(() => makeEl()), (k: string) => sharedMap[k] ?? null, () => availability, execGit,
    () => ({ active: true }), () => new Promise(() => {}), ScrollHandle, theme, () => env.layout,
    (k: string, v: unknown) => { sharedMap[k] = v; }, ScrollKeep,
    isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, base,
    closeSpaceEntry, openDiscoveredWorktreeClose, parseWorktreeListPorcelain, mergeWorktreeRows, probeMergeStatus,
    buildAndPublishDiscoveredWorktrees, focusTempWorktree, refreshPairWorktreesCache, renderWorktreeCategoryRow,
  );
  const view = new Spaces();
  view.reconnecting = {};
  view.folded = new Set(["cloud"]);
  view.refreshMachines = () => {};
  view.keep = new ScrollKeep();
  const cx = { timer: { every() {} }, notify() {}, spawn(fn: (cx: unknown) => Promise<unknown>) { tasks.push(fn(cx)); } };
  return { view, tasks, cx, moves, runs, overlays, env, sharedMap };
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
