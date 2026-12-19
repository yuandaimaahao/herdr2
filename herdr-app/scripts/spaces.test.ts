import { test, expect, spyOn } from "bun:test";
import { readFile } from "node:fs/promises";
import { mkdtempSync, mkdirSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { base, isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, ScrollKeep } from "../defaults/mods/spaces/list_model.js";
import { mergeWorktreeRows, parseWorktreeListPorcelain, probeMergeStatus } from "../defaults/mods/spaces/worktree_discovery.js";
import { closeSpaceEntry, openDiscoveredWorktreeClose } from "../defaults/mods/spaces/close_helper.js";
const source = (await readFile(new URL("../defaults/mods/spaces/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Spaces", "class Spaces").replace(/^export /gm, "");

type Space = { id: string; name?: string; folder: string; machine?: string | null; active?: boolean; tabs?: { id: string; panes: number }[] };
function harness(replies: unknown[] = [], storage = new Map<string, string>(), snapshot: Space[] = [], execGit?: (...args: any[]) => Promise<unknown>, watch?: (repo: string) => Promise<string[]>) {
  const calls: string[][] = [];
  const tasks: Promise<unknown>[] = [];
  const availability = [{ name: null as string | null, layout: "ready" }];
  const moves: { id: string; index: number }[] = [];
  const runs: Array<[string, any]> = [];
  const overlays: any[] = [];
  const handlers: Record<string, (...args: any[]) => void> = {};
  const env = {
    layout: null as unknown,
    panes: [] as { tab: string; terminal: string | null }[],
    terminals: [] as { address: string; labels?: Record<string, string> }[],
  };
  // The list's scroll position: the requests the view makes are what the sidebar would scroll by.
  const ScrollHandle = { new: () => ({ calls: [] as number[], scroll_to_item(index: number) { this.calls.push(index); }, on_scroll() { return true; } }) };
  const theme = () => new Proxy({}, { get: () => "#000000" });
  const tracked: unknown[] = [];
  const makeEl = () => {
    const node: any = { id: "", children: [], handlers: {} };
    const el: any = new Proxy(node, { get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        if (method === "id") node.id = args[0];
        if (String(method).startsWith("on_")) {
          handlers[String(method)] = args.at(-1);
          node.handlers[String(method)] = args.at(-1);
        }
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        if (method === "children") node.children.push(...args[0].map((c: any) => c?.node ?? c));
        if (method === "when" && args[0]) args[1](el);
        if (method === "track_scroll") tracked.push(args[0]);
        return el;
      };
    } });
    return el;
  };
  const Spaces = new Function(
    "View", "hc", "localStorage", "spaces", "panes", "terminals", "run", "openOverlay",
    "v_flex", "h_flex", "div", "svg", "shared", "machines", "exec", "window", "watchFolder",
    "ScrollHandle", "theme", "layout", "setShared", "ScrollKeep",
    "isManagedWorkerWorktreePath", "managedWorkerSpaces", "place", "where", "base",
    "closeSpaceEntry", "openDiscoveredWorktreeClose", "parseWorktreeListPorcelain", "mergeWorktreeRows", "probeMergeStatus",
    `${source}; return Spaces;`,
  )(
    class {},
    async (args: string[]) => {
      calls.push(args);
      const reply = replies.shift();
      if (reply instanceof Error) throw reply;
      return reply ?? { code: 0, stdout: "{}", stderr: "" };
    },
    { setItem(key: string, value: string) { storage.set(key, value); }, getItem(key: string) { return storage.get(key) ?? null; } },
    () => snapshot, () => env.panes, () => env.terminals,
    (name: string, args: any) => {
      runs.push([name, args]);
      if (name === "space.move") moves.push(args);
    },
    (spec: any) => overlays.push(spec),
    ...Array(4).fill(() => makeEl()), () => null, () => availability, execGit, () => ({ active: true }), watch,
    ScrollHandle, theme, () => env.layout, () => {}, ScrollKeep,
    isManagedWorkerWorktreePath, managedWorkerSpaces, place, where, base,
    closeSpaceEntry, openDiscoveredWorktreeClose, parseWorktreeListPorcelain, mergeWorktreeRows, probeMergeStatus,
  );
  const view = new Spaces();
  view.reconnecting = {};
  view.folded = new Set(["cloud"]);
  view.refreshMachines = () => {};
  view.keep = new ScrollKeep();
  const cx = { timer: { every() {} }, notify() {}, spawn(fn: (cx: unknown) => Promise<unknown>) { tasks.push(fn(cx)); } };
  return { view, calls, tasks, cx, storage, moves, runs, overlays, handlers, snapshot, availability, env, tracked };
}

test("git grouping reads refs for normal, detached, unborn and bare worktrees", async () => {
  // Git answers with real paths, and the temp folder is behind a link on macOS (/var -> /private/var).
  const root = realpathSync(mkdtempSync(join(tmpdir(), "herdr-spaces-")));
  const git = (cwd: string, ...args: string[]) => {
    const result = Bun.spawnSync(["git", ...args], { cwd, env: { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", GIT_AUTHOR_NAME: "Test", GIT_AUTHOR_EMAIL: "test@example.com", GIT_COMMITTER_NAME: "Test", GIT_COMMITTER_EMAIL: "test@example.com" } });
    if (result.exitCode) throw new Error(result.stderr.toString());
    return result.stdout.toString().trim();
  };
  const execGit = async (_command: string, args: string[], { cwd }: { cwd: string }) => {
    // Pin the C locale: the mod classifies git's "not a git repository" stderr text, which a
    // localized git (e.g. zh) would translate and turn a definitive "no repo" into "unsure".
    const result = Bun.spawnSync(["git", ...args], { cwd, env: { ...process.env, LANG: "C", LC_ALL: "C" } });
    return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  };
  const h = harness([], new Map(), [], execGit);
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set() });
  h.view.watch = () => {};
  const check = async (folder: string) => {
    const key = JSON.stringify([null, folder]);
    await h.view.check(key, h.cx);
    return h.view.git[key];
  };
  try {
    const repo = join(root, "repo");
    mkdirSync(repo);
    git(repo, "init", "-b", "main");
    expect(await check(repo)).toMatchObject({ branch: "main", ahead: 0, behind: 0, linked: false });
    git(repo, "commit", "--allow-empty", "-m", "base");
    git(repo, "branch", "upstream");
    git(repo, "branch", "--set-upstream-to=upstream");
    git(repo, "commit", "--allow-empty", "-m", "ahead");
    git(repo, "checkout", "upstream");
    git(repo, "commit", "--allow-empty", "-m", "behind");
    git(repo, "checkout", "main");
    git(repo, "tag", "main");
    expect(await check(repo)).toMatchObject({ name: "repo", branch: "main", ahead: 1, behind: 1, linked: false });
    const tree = join(root, "tree");
    git(repo, "worktree", "add", "-b", "topic", tree);
    expect(await check(tree)).toMatchObject({ branch: "topic", ahead: 0, behind: 0, linked: true, repo: JSON.stringify([null, join(repo, ".git")]) });
    git(tree, "checkout", "--detach");
    expect(await check(tree)).toMatchObject({ branch: "(detached)", ahead: 0, behind: 0 });
    expect(await check(root)).toBeNull();
    expect(h.view.unsure.has(JSON.stringify([null, root]))).toBe(false);
    const bare = join(root, "bare.git"), bareTree = join(root, "bare-tree");
    git(root, "clone", "--bare", repo, bare);
    expect(await check(bare)).toBeNull();
    git(bare, "worktree", "add", "-b", "bare-topic", bareTree);
    expect(await check(bareTree)).toMatchObject({ name: "bare", branch: "bare-topic", linked: true, repo: JSON.stringify([null, bare]) });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test.each(["--show-toplevel", "--git-common-dir"])("a failed %s keeps worktrees nested until git can answer again", async (failedRead) => {
  let failure: string | null = null;
  const snapshot = [{ id: "main", folder: "/repo" }, { id: "tree", folder: "/tree" }];
  const h = harness([], new Map(), snapshot, async (_command: string, args: string[], { cwd }: { cwd: string }) => {
    if (cwd === "/repo" && args.includes(failedRead) && failure) return { code: 128, stdout: "", stderr: failure };
    const stdout = args.includes("--show-toplevel") ? cwd + "\n"
      : args.includes("--git-common-dir") ? "/repo/.git\n"
      : args[0] === "symbolic-ref" ? "refs/heads/main\n" : "0 0\n";
    return { code: 0, stdout, stderr: "" };
  });
  h.view.init({}, h.cx);
  h.view.watch = () => {};
  const main = JSON.stringify([null, "/repo"]);
  const tree = JSON.stringify([null, "/tree"]);
  await h.view.check(main, h.cx);
  await h.view.check(tree, h.cx);
  const nesting = () => h.view.ordered().map((r: any) => [r.w.id, r.tree]);
  expect(nesting()).toEqual([["main", null], ["tree", "└─"]]);
  const cached = h.view.git[main];

  failure = "fatal: unable to create thread: Too many open files";
  await h.view.check(main, h.cx);
  expect(nesting()).toEqual([["main", null], ["tree", "└─"]]);
  expect(h.view.git[main]).toBe(cached);
  expect(h.view.unsure.has(main)).toBe(true);
  expect(h.view.due(Date.now() + 60001, snapshot, []).has(main)).toBe(true);

  failure = null;
  await h.view.check(main, h.cx);
  expect(h.view.unsure.has(main)).toBe(false);
  expect(nesting()).toEqual([["main", null], ["tree", "└─"]]);

  failure = "fatal: not a git repository (or any of the parent directories): .git";
  await h.view.check(main, h.cx);
  expect(h.view.git[main]).toBeNull();
  expect(h.view.unsure.has(main)).toBe(false);
  expect(nesting()).toEqual([["main", null], ["tree", null]]);
});

test("closing spaces forgets old git state but keeps a shown worktree", () => {
  const h = harness();
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), watching: new Map(), at: {}, busy: {}, ready: {} });
  const key = (folder: string) => JSON.stringify([null, folder]);
  for (let i = 0; i < 75; i++) {
    const folder = "/repo-" + i, repo = folder + "/.git";
    h.view.git[key(folder)] = { repo: key(repo) };
    h.view.checked[key(folder)] = 1;
    h.view.unsure.add(key(folder));
    h.view.due(100, [{ id: "current", folder }], []);
    expect(Object.keys(h.view.git)).toEqual([key(folder)]);
    expect([...h.view.unsure]).toEqual([key(folder)]);
    expect(Object.keys(h.view.checked)).toEqual([key(folder)]);
  }
  const repo = "/repo-74/.git";
  h.view.git[key("/worktree")] = { repo: key(repo) };
  h.view.due(100, [{ id: "tree", folder: "/worktree" }], []);
  h.view.due(100, [], []);
  expect(h.view.git).toEqual({});
  expect(h.view.checked).toEqual({});
  expect(h.view.unsure.size).toBe(0);
  expect(h.view.watching.size).toBe(0);
});

test("closing 75 quiet repos cancels each watch, preserving a shown worktree and reopened watch", async () => {
  const pending = new Set<Promise<string[]>>();
  let cancelled = 0;
  const h = harness([], new Map(), [], undefined, () => {
    let settle!: (paths: string[]) => void;
    const promise = Object.assign(new Promise<string[]>(resolve => { settle = resolve; }), {
      cancel() { if (pending.delete(promise)) { cancelled++; settle([]); } },
    });
    pending.add(promise);
    return promise;
  });
  Object.assign(h.view, { git: {}, watching: new Map(), checked: {}, unsure: new Set(), at: {}, busy: {}, ready: {} });
  let refreshes = 0;
  h.view.refreshGit = () => refreshes++;
  const key = (folder: string) => JSON.stringify([null, folder]);
  for (let i = 0; i < 75; i++) {
    const repo = "/repo-" + i + "/.git", folder = "/repo-" + i;
    h.view.git[key(folder)] = { repo: key(repo) };
    h.view.git[key("/worktree")] = { repo: key(repo) };
    h.view.watch(repo, h.cx);
    h.view.watch(repo, h.cx);
    expect(pending.size).toBe(1);
    h.view.due(100, [{ id: "tree", folder: "/worktree" }], []);
    expect(pending.size).toBe(1);
    h.view.due(100, [], []);
    expect(pending.size).toBe(0);
  }
  // Reopen before the old cancelled continuation runs.
  const repo = "/repo-74/.git";
  h.view.git[key("/repo-74")] = { repo: key(repo) };
  h.view.watch(repo, h.cx);
  await Promise.resolve();
  expect(h.view.watching.has(repo)).toBe(true);
  expect(pending.size).toBe(1);
  h.view.due(100, [], []);
  await Promise.all(h.tasks);
  expect(cancelled).toBe(76);
  expect(refreshes).toBe(0);
  expect(h.view.watching.size).toBe(0);
});

const machine = { name: "cloud", id: "old", target: "user@host", session: null, via: false };

test("Connect removes then pairs the same SSH machine, ignoring repeat clicks", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect(machine, cx);
  view.reconnect(machine, cx);
  await Promise.all(tasks);
  expect(calls).toEqual([
    ["machine", "rm", "cloud", "--json"],
    ["machine", "add", "user@host", "--name", "cloud", "--json"],
  ]);
  expect(view.reconnecting).toEqual({});
  expect(view.folded.has("cloud")).toBe(false);
});

test("Connect preserves a via command and nondefault core session", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect({ ...machine, via: true, target: "ssh -p 2222 host", session: "work" }, cx);
  await Promise.all(tasks);
  expect(calls[1]).toEqual([
    "machine", "add", "--via", "ssh -p 2222 host", "--name", "cloud", "--session", "work", "--json",
  ]);
});

test("a failed removal never adds, and a failed add remains retryable without another removal", async () => {
  const failure = { code: 1, stdout: "", stderr: '{"error":{"message":"no connection"}}' };
  const removed = harness([failure]);
  removed.view.reconnect(machine, removed.cx);
  await Promise.all(removed.tasks);
  expect(removed.calls).toHaveLength(1);
  expect(removed.view.reconnecting.cloud.error).toBe("no connection");
  expect(removed.view.reconnecting.cloud.removed).toBe(false);

  const added = harness([{ code: 0 }, failure]);
  added.view.reconnect(machine, added.cx);
  await Promise.all(added.tasks);
  expect(added.view.reconnecting.cloud.machine).toEqual(machine);
  expect(added.view.reconnecting.cloud.busy).toBe(false);
  added.view.reconnect(machine, added.cx);
  await Promise.all(added.tasks);
  expect(added.calls.map(c => c[1])).toEqual(["rm", "add", "add"]);
  expect(added.view.reconnecting).toEqual({});
});

test("temporary reconnects remain temporary", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect({ ...machine, temporary: true }, cx);
  await Promise.all(tasks);
  expect(calls[1]).toContain("--temp");
});

test("failed pairing survives a sidebar restart and retries without removal", async () => {
  const failed = harness([{ code: 0 }, { code: 1, stderr: "core too old" }]);
  failed.view.reconnect(machine, failed.cx);
  await Promise.all(failed.tasks);
  const restarted = harness([], failed.storage);
  restarted.view.init({}, restarted.cx);
  expect(restarted.view.reconnecting.cloud.machine).toEqual(machine);
  expect(restarted.view.reconnecting.cloud.error).toBe("core too old");
  expect(restarted.view.reconnecting.cloud.busy).toBe(false);
  restarted.view.reconnect(machine, restarted.cx);
  await Promise.all(restarted.tasks);
  expect(restarted.calls.map(c => c[1])).toEqual(["add"]);
  const completed = harness([], failed.storage);
  completed.view.init({}, completed.cx);
  expect(completed.view.reconnecting).toEqual({});
});

test("unexpected transport failures clear the busy state", async () => {
  const { view, tasks, cx } = harness([new Error("offline")]);
  view.reconnect(machine, cx);
  await Promise.all(tasks);
  expect(view.reconnecting.cloud.busy).toBe(false);
  expect(view.reconnecting.cloud.error).toBe("offline");
});

function orderedHarness(ids: string[]) {
  const h = harness([], new Map(), ids.map(id => ({ id, folder: "/" + id })));
  h.view.git = {};
  h.view.shown = new Set(ids);
  h.view.born = {};
  h.view.pressed = null;
  h.view.over = null;
  const git = (id: string, repo: string, linked: boolean) => {
    const s = h.snapshot.find(s => s.id === id)!;
    h.view.git[JSON.stringify([s.machine ?? null, s.folder])] = { repo, linked };
  };
  const flush = () => {
    for (const { id, index } of h.moves.splice(0)) {
      const from = h.snapshot.findIndex(s => s.id === id);
      h.snapshot.splice(index - 1, 0, h.snapshot.splice(from, 1)[0]);
    }
  };
  const rows = () => h.view.ordered();
  const order = () => h.snapshot.map(s => s.id);
  return { ...h, git, flush, rows, order };
}

test("Spaces hides dedicated ACP and remote CLI Pair workspaces but keeps shared tabs and ordinary panes", () => {
  const h = orderedHarness(["main", "sub", "mixed", "remote"]);
  h.snapshot[3].machine = "cloud";
  for (const s of h.snapshot) s.tabs = [{ id: s.id, panes: 1 }];
  h.snapshot[2].tabs!.push({ id: "shell", panes: 1 });
  h.env.panes = [
    { tab: "main", terminal: "t1" }, { tab: "sub", terminal: "a1" },
    { tab: "mixed", terminal: "a2" }, { tab: "shell", terminal: "t2" },
    { tab: "remote", terminal: "cloud/t1" },
  ];
  h.env.terminals = [
    { address: "t1", labels: { "pair.sub": "a1" } },
    ...["a1", "a2", "cloud/t1"].map(address => ({ address, labels: { "pair.role": "sub" } })),
  ];
  const visible = () => h.rows().map((r: any) => r.w.id);
  expect(visible()).toEqual(["main", "mixed"]);
  expect(h.moves).toEqual([]);
  h.snapshot[1].tabs![0].panes = 2;
  h.env.panes.push({ tab: "sub", terminal: null });
  expect(visible()).toEqual(["main", "sub", "mixed"]);
  h.env.panes.at(-1)!.terminal = "a3";
  h.env.terminals.push({ address: "a3", labels: { "pair.role": "reviewer" } });
  expect(visible()).toEqual(["main", "mixed"]);
  h.env.terminals[1].labels = {};
  expect(visible()).toEqual(["main", "sub", "mixed"]);
});

test("Spaces hides dedicated Pair reviewer, explorer and Drove worker workspaces", () => {
  const h = orderedHarness(["main", "review", "explore", "worker", "run", "mixed"]);
  for (const s of h.snapshot) s.tabs = [{ id: s.id, panes: 1 }];
  h.snapshot[5].tabs!.push({ id: "shell", panes: 1 });
  h.env.panes = [
    { tab: "main", terminal: "t1" },
    { tab: "review", terminal: "a1" },
    { tab: "explore", terminal: "a2" },
    { tab: "worker", terminal: "a3" },
    { tab: "run", terminal: "a4" },
    { tab: "mixed", terminal: "a5" },
    { tab: "shell", terminal: "t2" },
  ];
  h.env.terminals = [
    { address: "t1", labels: {} },
    { address: "a1", labels: { "pair.role": "reviewer", "pair.main": "t1" } },
    { address: "a2", labels: { "pair.role": "explorer", "pair.main": "t1" } },
    { address: "a3", labels: { "drove.worker": "w-7", "drove.run": "r-1" } },
    { address: "a4", labels: { "drove.run": "r-2" } },
    { address: "a5", labels: { "drove.worker": "w-8" } },
    { address: "t2", labels: {} },
  ];
  const visible = () => h.rows().map((r: any) => r.w.id);
  expect(visible()).toEqual(["main", "mixed"]);
  // A pane whose terminal is missing from the snapshot keeps its space visible.
  h.env.panes[3].terminal = null;
  expect(visible()).toEqual(["main", "worker", "mixed"]);
  h.env.panes[3].terminal = "a3";
  // Cleared or whitespace-only labels (a kept sub after unbind, an ended Drove run) show the space again.
  h.env.terminals[1].labels = {};
  h.env.terminals[4].labels = { "drove.run": "   " };
  expect(visible()).toEqual(["main", "review", "run", "mixed"]);
});

test("Drove worktrees do not participate in nesting or shift the move index of a visible checkout", () => {
  const h = orderedHarness(["drove", "topic", "main"]);
  h.snapshot[0].tabs = [{ id: "worker", panes: 1 }];
  h.env.panes.push({ tab: "worker", terminal: "a1" });
  h.env.terminals.push({ address: "a1", labels: { "drove.worker": "w-1", "drove.run": "r-9" } });
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  h.git("drove", "repo", true);
  expect(h.rows().map((r: any) => [r.w.id, r.tree])).toEqual([["main", null], ["topic", "└─"]]);
  expect(h.moves).toEqual([{ id: "main", index: 2 }]);
  h.flush();
  h.rows();
  expect(h.order()).toEqual(["drove", "main", "topic"]);
  expect(h.moves).toEqual([]);
});

test("Pair worktrees do not participate in nesting or shift the move index of a visible checkout", () => {
  const h = orderedHarness(["sub", "topic", "main"]);
  h.snapshot[0].tabs = [{ id: "child", panes: 1 }];
  h.env.panes.push({ tab: "child", terminal: "t2" });
  h.env.terminals.push({ address: "t2", labels: { "pair.role": "sub" } });
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  h.git("sub", "repo", true);
  expect(h.rows().map((r: any) => [r.w.id, r.tree])).toEqual([["main", null], ["topic", "└─"]]);
  expect(h.moves).toEqual([{ id: "main", index: 2 }]);
  h.flush();
  h.rows();
  expect(h.order()).toEqual(["sub", "main", "topic"]);
  expect(h.moves).toEqual([]);
});

test("Spaces unconditionally hides daemon-owned Pair/Drove worktrees regardless of labels, tabs, or shells, while keeping user worktrees and main spaces", () => {
  const pairWt = "/home/u/.local/state/herdr2/default/pair/pair/worktrees/herdr2-wt-2293009-6649325d";
  const droveRunWt = "/home/u/.local/state/herdr2/default/drove/worktrees/run_abc/herdr2-wt-99-xyz";
  const winPairWt = "C:\\Users\\u\\AppData\\Local\\herdr2\\default\\pair\\worktrees\\herdr2-wt-42-abcd";
  const providerWt = "/home/u/.local/state/herdr2/default/pair/worktrees/herdr2-wt-provider-xyz";
  const forkWt = "/home/u/.local/state/herdr2/worktrees/forks/repo-fk1";
  const manualWt = "/home/u/.herdr/worktrees/repo/feat-demo";

  const snapshot = [
    { id: "main", folder: "/home/u/repo", tabs: [{ id: "tb-main", panes: 1, active: false }, { id: "tb-sub-tab", panes: 1, active: true }] },
    { id: "pair-wt", folder: pairWt, tabs: [{ id: "tb-shell", panes: 1 }] },
    { id: "drove-run-wt", folder: droveRunWt, tabs: [{ id: "tb-drove-run", panes: 1 }] },
    { id: "win-wt", folder: winPairWt, tabs: [] },
    { id: "prov-wt", folder: providerWt, tabs: [{ id: "tb-prov", panes: 1 }] },
    { id: "unnamed-wt", folder: "", tabs: [{ id: "tb-unnamed", panes: 1, active: true }] },
    { id: "fork-wt", folder: forkWt, tabs: [{ id: "tb-fork", panes: 1 }] },
    { id: "manual-wt", folder: manualWt, tabs: [{ id: "tb-manual", panes: 1 }] },
  ];
  const h = harness([], new Map(), snapshot);
  h.view.git = {};
  h.view.checked = {};
  h.view.unsure = new Set();
  h.view.watching = new Map();
  h.view.at = {};
  h.view.busy = {};
  h.view.ready = {};
  h.view.shown = new Set(snapshot.map((s) => s.id));
  h.view.born = {};
  // Even with cleared labels (unbind --keep-sub), missing terminals, or regular shell tabs:
  h.env.panes = [
    { tab: "tb-main", terminal: "t1", cwd: "/home/u/repo" },
    { tab: "tb-sub-tab", terminal: "t2", cwd: pairWt, focused: true },
    { tab: "tb-shell", terminal: "t3", cwd: pairWt },
    { tab: "tb-prov", terminal: null, cwd: providerWt },
    { tab: "tb-unnamed", terminal: "t4", cwd: pairWt, focused: true },
    { tab: "tb-fork", terminal: "t5", cwd: forkWt },
    { tab: "tb-manual", terminal: "t6", cwd: manualWt },
  ] as any;
  h.env.terminals = [
    { address: "t1", labels: {} },
    { address: "t2", labels: { "pair.role": "sub" } },
    { address: "t3", labels: {} },
    { address: "t4", labels: {} },
    { address: "t5", labels: {} },
    { address: "t6", labels: {} },
  ];
  const visible = h.view.ordered().map((r: any) => r.w.id);
  expect(visible).toEqual(["main", "fork-wt", "manual-wt"]);
  // Main space keeps its own repo path for git lookups even while its Pair sub-agent tab is focused.
  const due = h.view.due(Date.now(), snapshot, h.env.panes);
  expect(due.has(JSON.stringify([null, "/home/u/repo"]))).toBe(true);
  expect([...due].some((k: string) => k.includes("herdr2-wt-"))).toBe(false);
});

test("the sidebar reconciles a full batch once, then the core echo is a no-op", () => {
  const h = orderedHarness(["other", "a", "main", "tail", "b"]);
  h.git("main", "repo", false);
  h.git("a", "repo", true);
  h.git("b", "repo", true);
  expect(h.rows().map((r: any) => r.w.id)).toEqual(["other", "main", "a", "b", "tail"]);
  expect(h.moves).toEqual([{ id: "main", index: 2 }, { id: "b", index: 4 }]);
  h.rows();
  expect(h.moves).toHaveLength(2);
  h.flush();
  h.rows();
  expect(h.moves).toEqual([]);
  expect(h.order()).toEqual(["other", "main", "a", "b", "tail"]);
});

test("unshown spaces are preserved and orphan worktrees stay in model order", () => {
  const h = orderedHarness(["new", "orphan", "a", "main"]);
  h.view.shown.delete("new");
  h.view.born.new = Date.now();
  h.git("orphan", "elsewhere", true);
  h.git("main", "repo", false);
  h.git("a", "repo", true);
  expect(h.rows().map((r: any) => r.w.id)).toEqual(["orphan", "main", "a"]);
  h.flush();
  expect(h.order()).toEqual(["new", "orphan", "main", "a"]);
});

test("machines and duplicate main-checkout spaces keep their own order", () => {
  const h = orderedHarness(["a", "main", "main2", "remote-a", "remote-main"]);
  for (const s of h.snapshot) if (s.id.startsWith("remote-")) s.machine = "cloud";
  h.git("main", "local-repo", false);
  h.git("main2", "local-repo", false);
  h.git("a", "local-repo", true);
  h.git("remote-main", "remote-repo", false);
  h.git("remote-a", "remote-repo", true);
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["main", "a", "main2", "remote-main", "remote-a"]);
  expect(h.rows().filter((r: any) => r.tree).map((r: any) => r.w.id)).toEqual(["a", "remote-a"]);
  expect(h.moves).toEqual([]);
});

test("dragging a main checkout moves the right id and its children follow", () => {
  const h = orderedHarness(["other", "topic", "main", "last"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  const first = h.rows();
  h.flush();
  // The row was built before reconciliation: neither its old index nor the
  // dragged row's old index may be used to resolve the drop.
  h.view.pressed = "main";
  h.view.over = "last";
  h.view.row(first.find((r: any) => r.w.id === "last"), {});
  h.handlers.on_mouse_up({}, h.cx);
  expect(h.moves).toEqual([{ id: "main", index: 4 }]);
  h.flush();
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["other", "last", "main", "topic"]);
  h.rows();
  expect(h.moves).toEqual([]);
});

test("a machine becoming ready retries a previously rejected batch", () => {
  const h = orderedHarness(["topic", "main"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  h.availability[0].layout = "unavailable";
  h.rows();
  h.moves.splice(0); // The unavailable machine rejected the moves.
  h.rows();
  expect(h.moves).toEqual([]);
  h.availability[0].layout = "ready";
  h.rows();
  expect(h.moves).toEqual([{ id: "main", index: 1 }]);
  h.flush();
  h.rows();
  expect(h.moves).toEqual([]);
});

test("a lost write retries after settling even without an intermediate ordered render", () => {
  const now = spyOn(Date, "now").mockReturnValue(10000);
  try {
    const h = orderedHarness(["topic", "main"]);
    h.git("main", "repo", false);
    h.git("topic", "repo", true);
    h.rows();
    h.flush();
    // A mirror conflict restores the original same-ID order before rendering.
    h.snapshot.reverse();
    now.mockReturnValue(10999);
    h.rows();
    expect(h.moves).toEqual([]);
    now.mockReturnValue(11000);
    let notified = false;
    h.view.due = () => new Set();
    h.view.checkNew({ notify() { notified = true; } });
    expect(notified).toBe(true);
    h.rows();
    expect(h.moves).toEqual([{ id: "main", index: 1 }]);
    h.rows();
    expect(h.moves).toHaveLength(1);
    h.flush();
    h.rows();
    now.mockReturnValue(12000);
    h.rows();
    expect(h.moves).toEqual([]);
    expect(h.view.ordering).toBeNull();
  } finally {
    now.mockRestore();
  }
});

test("settled retries wait for the affected machine to be ready", () => {
  const now = spyOn(Date, "now").mockReturnValue(10000);
  try {
    const h = orderedHarness(["topic", "main"]);
    h.git("main", "repo", false);
    h.git("topic", "repo", true);
    h.availability[0].layout = "unavailable";
    h.rows();
    h.moves.splice(0);
    now.mockReturnValue(12000);
    expect(h.view.orderingDue(Date.now())).toBe(false);
    h.rows();
    expect(h.moves).toEqual([]);
    h.availability[0].layout = "ready";
    h.rows();
    expect(h.moves).toEqual([{ id: "main", index: 1 }]);
  } finally {
    now.mockRestore();
  }
});

test("no reconciliation without a rendered sidebar", () => {
  const h = orderedHarness(["topic", "main"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  expect(h.moves).toEqual([]);
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["main", "topic"]);
});

test("git checks run a few spaces at a time, not every space at once", async () => {
  let running = 0, most = 0;
  const execGit = async () => {
    running++;
    most = Math.max(most, running);
    await new Promise((resolve) => setTimeout(resolve, 1));
    running--;
    return { code: 0, stdout: "/repo\n", stderr: "" };
  };
  const h = harness([], new Map(), [], execGit);
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), pending: new Set(), watching: new Map() });
  h.view.watch = () => {};
  const keys = Array.from({ length: 40 }, (_, i) => JSON.stringify([null, `/repo/${i}`]));
  h.view.refreshGit(keys, h.cx);
  await Promise.all(h.tasks);
  expect(Object.values(h.view.git).filter(Boolean)).toHaveLength(40);
  expect(most).toBeLessThanOrEqual(12);
});

// The list scrolls by its direct children, so the active space's place counts machine headers too.
function scrollHarness(spaces: Space[]) {
  const h = harness([], new Map(), spaces);
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), pending: new Set(), watching: new Map(), folded: new Set(), machines: [] });
  h.view.shown = new Set(spaces.map(s => s.id));
  h.view.born = {};
  return h;
}
const withHandle = (h: ReturnType<typeof harness>) => { h.view.scroll = { calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); } }; return h; };
const spaceList = (ids: string[], active: string, remote: string[] = []): Space[] =>
  ids.map(id => ({ id, folder: "/" + id, active: id === active, ...(remote.includes(id) ? { machine: "cloud" } : {}) }));

test.each([100, 240])("the %ipx sidebar skips Pair spaces when revealing the active row", (px) => {
  const h = withHandle(scrollHarness(spaceList(["main", "worker", "other"], "worker")));
  h.env.layout = { id: "sidebar", size: { px } };
  h.snapshot[1].tabs = [{ id: "child", panes: 1 }];
  h.env.panes.push({ tab: "child", terminal: "a1" });
  h.env.terminals.push({ address: "a1", labels: { "pair.role": "sub" } });
  h.view.render();
  expect(h.view.scroll.calls).toEqual([]);
  h.snapshot[1].active = false;
  h.snapshot[2].active = true;
  h.view.render();
  expect(h.view.scroll.calls).toEqual([1]);
});

test("the sidebar skips Drove spaces when revealing the active row", () => {
  const h = withHandle(scrollHarness(spaceList(["main", "worker", "other"], "worker")));
  h.snapshot[1].tabs = [{ id: "child", panes: 1 }];
  h.env.panes.push({ tab: "child", terminal: "a1" });
  h.env.terminals.push({ address: "a1", labels: { "drove.worker": "w-1", "drove.run": "r-3" } });
  h.view.render();
  expect(h.view.scroll.calls).toEqual([]);
  h.snapshot[1].active = false;
  h.snapshot[2].active = true;
  h.view.render();
  expect(h.view.scroll.calls).toEqual([1]);
});

test("the active space is brought into view once, and left alone while it stays put", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "b", "c", "d"], "c")));
  h.view.render();
  expect(h.view.scroll.calls).toEqual([2]);
  expect(h.tracked).toEqual([h.view.scroll]); // the list is the area that handle scrolls
  h.view.render();
  h.view.render();
  expect(h.view.scroll.calls).toEqual([2]);
  h.snapshot.forEach(s => { s.active = s.id === "a"; });
  h.view.render();
  expect(h.view.scroll.calls).toEqual([2, 0]);
});

test("the active space's place counts a remote machine's header and rows", () => {
  const ids = ["a", "b", "r1", "r2"];
  const h = withHandle(scrollHarness(spaceList(ids, "r2", ["r1", "r2"])));
  h.view.render();
  // children: this computer's header, a, b, cloud's header, r1, r2
  expect(h.view.scroll.calls).toEqual([5]);
});

test("a folded machine's active space has no row to reveal", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "r1"], "r1", ["r1"])));
  h.view.folded = new Set(["cloud"]);
  h.view.render();
  expect(h.view.scroll.calls).toEqual([]);
});

test("the narrow rail reveals the same child", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "b", "c"], "c")));
  h.env.layout = { id: "sidebar", size: { px: 100 } };
  h.view.render();
  expect(h.view.scroll.calls).toEqual([2]);
});

test("the list reveals the active space again when its viewport shrinks, and only then", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "b", "c", "d"], "d")));
  let notified = 0;
  h.cx.notify = () => { notified++; };
  h.view.render();
  expect(h.view.scroll.calls).toEqual([3]);
  h.handlers.on_size_change({ width: 200, height: 60 }, h.cx); // first observation just records the height
  expect(h.view.scroll.calls).toEqual([3]);
  expect(notified).toBe(0);
  h.handlers.on_size_change({ width: 200, height: 80 }, h.cx); // growth never reveals
  expect(h.view.scroll.calls).toEqual([3]);
  h.handlers.on_size_change({ width: 200, height: 60 }, h.cx); // a genuine shrink reveals
  expect(h.view.scroll.calls).toEqual([3, 3]);
  expect(notified).toBe(1);
  h.view.render();
  expect(h.view.scroll.calls).toEqual([3, 3]);
});

test("a size change with no active row drawn asks for nothing", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "r1"], "r1", ["r1"])));
  h.view.folded = new Set(["cloud"]);
  h.view.render();
  h.handlers.on_size_change({ width: 200, height: 60 }, h.cx);
  h.handlers.on_size_change({ width: 200, height: 40 }, h.cx); // even a real shrink: no row to reveal
  expect(h.view.scroll.calls).toEqual([]);
});

test("a machine header shifting the active row's place does not re-scroll", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "b", "c", "d"], "b")));
  h.view.render();
  expect(h.view.scroll.calls).toEqual([1]);
  // A machine joins: its header and rows come after this computer's, and now this computer gets a
  // header too, so the same active space sits one child further down. The active space itself did
  // not change and the list is where the person left it, so nothing scrolls.
  h.snapshot.push({ id: "r1", folder: "/r1", machine: "cloud", active: false });
  h.view.shown.add("r1");
  h.view.render();
  expect(h.view.scroll.calls).toEqual([1]);
  h.view.render();
  expect(h.view.scroll.calls).toEqual([1]);
});

test("locked space with an open agent keeps its folder even when a terminal tab cds elsewhere", () => {
  const lockedSpace = {
    id: "sp-a",
    folder: "/work/ProjA",
    locked: true,
    tabs: [{ id: "tb-sh", active: true }],
  };
  const unlockedSpace = {
    id: "sp-free",
    folder: "/work/ProjA",
    locked: false,
    tabs: [{ id: "tb-sh", active: true }],
  };
  const panes = [{ tab: "tb-sh", focused: true, cwd: "/work/ProjB" }];
  expect(place(lockedSpace, panes)).toBe("/work/ProjA");
  expect(place(unlockedSpace, panes)).toBe("/work/ProjB");

  // Inactive split workspace: `focused` is false on all panes until clicked, so `tab_focused`
  // must resolve the active tab's focused pane right away instead of drifting to the first pane.
  const inactiveSplitSpace = {
    id: "sp-split",
    folder: "/work/StaleInit",
    locked: false,
    active: false,
    tabs: [{ id: "tb-split", active: true }],
  };
  const splitPanes = [
    { tab: "tb-split", focused: false, tab_focused: false, cwd: "/work/LeftRepo" },
    { tab: "tb-split", focused: false, tab_focused: true, cwd: "/work/RightRepo" },
  ];
  expect(place(inactiveSplitSpace, splitPanes)).toBe("/work/RightRepo");
});

test("spaces list scroll container keeps a stable id", () => {
  // Without an explicit id the shell keys the element by its per-render spec index,
  // so any sibling/child shape change remounts the scroll area and its observers.
  expect(source).toMatch(/v_flex\(\)\.id\("spaces-list"\)\.[^\n]*track_scroll\(this\.scroll\)/);
});

test("scroll container wires wheel and offset tracking into the reveal policy", () => {
  expect(source).toMatch(/on_scroll_wheel\(\(\) => \{ this\.keep\.userMoved\(\); \}\)/);
  expect(source).toMatch(/this\.scroll\.on_scroll\(\(\) => this\.keep\.userMoved\(\)\)/);
  expect(source).toMatch(/this\.keep\.reveal\(sp\.find\(p => p\.active\)\?\.id \?\? null, this\.activeAt\)/);
  // The old unconditional guards must be gone.
  expect(source).not.toMatch(/this\.activeAt !== this\.revealedAt/);
  expect(source).not.toMatch(/scroll_to_item\(this\.activeAt\); cx\.notify\(\)/);
});

test("the person's wheel or scrollbar move suppresses auto-reveal until the active space changes", () => {
  const h = withHandle(scrollHarness(spaceList(["a", "b", "c", "d"], "d")));
  h.view.render();
  expect(h.view.scroll.calls).toEqual([3]);
  h.handlers.on_scroll_wheel({}, h.cx); // wheel over the list
  h.view.render();
  expect(h.view.scroll.calls).toEqual([3]); // background re-render: stays put
  // Switching to another workspace still reveals it, and clears the suppression.
  h.snapshot.forEach(s => { s.active = s.id === "a"; });
  h.view.render();
  expect(h.view.scroll.calls).toEqual([3, 0]);
  // A later shrink reveals again now that the suppression was cleared.
  h.handlers.on_size_change({ width: 200, height: 60 }, h.cx);
  h.handlers.on_size_change({ width: 200, height: 40 }, h.cx);
  expect(h.view.scroll.calls).toEqual([3, 0, 0]);
});

test("reveal policy: re-renders and index shifts never re-scroll; a real active change does", () => {
  const k = new ScrollKeep();
  expect(k.reveal("a", 3)).toBe(3); // first render reveals the active space
  expect(k.reveal("a", 3)).toBeNull(); // identical re-render: nothing moves
  expect(k.reveal("a", 5)).toBeNull(); // index shifted by background updates: stays put
  expect(k.reveal("a", -1)).toBeNull(); // active row temporarily undrawn: stays put
  k.userMoved();
  expect(k.reveal("a", 7)).toBeNull(); // the person's scroll wins over any shift
  expect(k.shrank(100, 7)).toBeNull(); // first height observation primes the known height
  expect(k.reveal("b", 2)).toBe(2); // switching workspaces reveals the new one...
  expect(k.reveal("b", 4)).toBeNull(); // ...and clears the suppression
  expect(k.shrank(90, 4)).toBe(4);
});

test("reveal policy: the active row appearing later is revealed once, unless the person scrolled", () => {
  const k = new ScrollKeep();
  expect(k.reveal("a", -1)).toBeNull(); // active space not drawn yet
  expect(k.reveal("a", 6)).toBe(6); // its row shows up: reveal once
  expect(k.reveal("a", 6)).toBeNull();

  const k2 = new ScrollKeep();
  k2.reveal("a", -1);
  k2.userMoved();
  expect(k2.reveal("a", 6)).toBeNull(); // scrolled while the row was absent: leave it be
});

test("shrink reveal: only a genuine shrink after a known height, never after user scroll", () => {
  const k = new ScrollKeep();
  expect(k.shrank(400, 3)).toBeNull(); // first observation (mount) is not a shrink
  expect(k.shrank(400, 3)).toBeNull(); // unchanged size
  expect(k.shrank(500, 3)).toBeNull(); // growth
  expect(k.shrank(380, 3)).toBe(3); // real shrink reveals the active row
  expect(k.shrank(380, 3)).toBeNull();
  expect(k.shrank(0, 3)).toBeNull(); // collapsed to zero: never reveals
  k.userMoved();
  expect(k.shrank(300, 3)).toBeNull(); // the person scrolled: shrink leaves the view alone
});

function findNodeById(node: any, id: string): any {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const hit = findNodeById(child, id);
    if (hit) return hit;
  }
  return null;
}

test("parseWorktreeListPorcelain keeps session and user worktrees while hiding Pair/Drove temp worktrees", () => {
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
  expect(entries.map((e) => ({ name: e.name, branch: e.branch, detached: e.detached, path: e.path }))).toEqual([
    { name: "herdr2-bug-repair", branch: "bug-repair", detached: false, path: "/state/herdr2/default/worktrees/sessions/herdr2-bug-repair" },
    { name: "herdr2-pair", branch: "pair", detached: false, path: "/state/herdr2/default/worktrees/sessions/herdr2-pair" },
    { name: "detached-exp", branch: "(detached)", detached: true, path: "/wt/detached-exp" },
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

  // Case 1: main checkout is open alongside one open worktree space.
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

  // Case 2: only the linked worktree space is open (no main checkout space).
  const listWithoutMain = [listWithMain[1]];
  const mergedWithoutMain = mergeWorktreeRows(listWithoutMain, new Map(), extraByRepo, []);
  expect(mergedWithoutMain.map((r) => ({ id: r.w.id, virtual: Boolean(r.virtual), tree: r.tree }))).toEqual([
    { id: "sp-wt1", virtual: false, tree: null },
    { id: "wt:local:/wt/feature-a", virtual: true, tree: "├─" },
    { id: "wt:local:/state/sessions/herdr2-pair", virtual: true, tree: "└─" },
  ]);
});

test("Spaces discovers non-subagent worktrees once per repo, keeps space.move clean, preserves activeAt, and wires click + close dialog", async () => {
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
  const h = harness([], new Map(), snap, execGit, () => new Promise(() => {}));
  Object.assign(h.view, {
    git: {},
    checked: {},
    unsure: new Set(),
    pending: new Set(),
    busy: {},
    ready: {},
    at: {},
    watching: new Map(),
    shown: new Set(snap.map((s) => s.id)),
    born: {},
    repoWorktrees: {},
    machines: [],
    scroll: { calls: [] as number[], scroll_to_item(i: number) { this.calls.push(i); }, on_scroll() { return true; } },
  });
  h.view.watch = () => {};

  const mainKey = JSON.stringify([null, "/work/herdr2"]);
  h.view.refreshGit(new Set([mainKey]), h.cx);
  await Promise.all(h.tasks);
  expect(worktreeListCalls).toBe(1);
  expect(h.view.repoWorktrees[repo].map((w: any) => w.name)).toEqual(["herdr2-pair"]);

  // Virtual row sits between sp-main (0) and sp-bottom (2), so activeAt is 2 and no space.move is emitted.
  const rendered = h.view.render();
  expect(h.moves).toEqual([]);
  expect(h.view.activeAt).toBe(2);
  expect(h.view.scroll.calls).toEqual([2]);

  const virtualId = "wt:local:/state/herdr2/default/worktrees/sessions/herdr2-pair";
  const wtRow = findNodeById(rendered.node, `space-${virtualId}`);
  expect(wtRow).not.toBeNull();
  // Pair temp worktree must NOT appear.
  expect(findNodeById(rendered.node, "space-wt:local:/state/herdr2/default/pair/worktrees/herdr2-wt-999-sub")).toBeNull();

  // Left-click opens a space in the discovered worktree.
  wtRow.handlers.on_click();
  expect(h.runs).toContainEqual(["space.new", { folder: "/state/herdr2/default/worktrees/sessions/herdr2-pair", machine: "" }]);

  // Hovering the virtual row shows its × button, which opens the worktree close/delete dialog with deleteWorktree pre-checked.
  h.view.hoveredSpace = virtualId;
  const hoveredTree = h.view.render();
  const closeBtn = findNodeById(hoveredTree.node, `space-close-${virtualId}`);
  expect(closeBtn).not.toBeNull();
  closeBtn.handlers.on_click({}, { stop_propagation() {}, notify() {} });
  expect(h.overlays).toHaveLength(1);
  expect(h.overlays[0]).toMatchObject({
    mod: "worktree",
    kind: "dialog",
    props: {
      action: "close",
      space: null,
      worktreeSpaceId: null,
      worktreeName: "herdr2-pair",
      worktreeFolder: "/state/herdr2/default/worktrees/sessions/herdr2-pair",
      worktreeBranch: "pair",
      mainSpaceId: "sp-main",
      mainSpaceName: "herdr2",
      mainFolder: "/work/herdr2",
      machine: null,
      deleteWorktree: true,
    },
  });

  // Closing an open space triggers refreshAllWorktrees through cx.spawn.
  h.view._spaceIds = new Set(["sp-main", "sp-bottom", "sp-closed-wt"]);
  h.tasks.length = 0;
  h.view.checkNew(h.cx);
  await Promise.all(h.tasks);
  expect(worktreeListCalls).toBe(2);

  // Narrow rail skips virtual rows so activeAt shifts cleanly to 1.
  h.env.layout = { id: "sidebar", size: { px: 60 } };
  h.view.render();
  expect(h.view.activeAt).toBe(1);
});
