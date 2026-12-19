import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { mkdtempSync, mkdirSync, realpathSync, rmSync, existsSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { normalizePath, resolveWorktreeAgents, samePath } from "../defaults/mods/worktree/merge_model.js";

const source = (await readFile(new URL("../defaults/mods/worktree/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Worktree", "class Worktree");

// The dialog's git plumbing, built per harness so every git call routes through
// the harness's recording exec answerer exactly like the app's `exec` did.
const gitHelpersSource = (await readFile(new URL("../defaults/mods/worktree/git_helpers.js", import.meta.url), "utf8"))
  .replace(/^import[\s\S]*?from\s+["'][^"']+["'];?\s*\n/gm, "").replace(/^export /gm, "");

// Execute conditional builders and retain text and handlers, without native GPUI layout.
function element() {
  const node = { id: "", children: [] as any[], onClick: null as ((e: any, cx: any) => void) | null };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") node.onClick = args[0];
      if (method === "child") node.children.push(args[0]?.node ?? args[0]);
      if (method === "children") node.children.push(...args[0].map((child: any) => child?.node ?? child));
      if (method === "when" && args[0]) args[1](el);
      return el;
    };
  } });
  return el;
}
function textOf(node: any): string {
  return typeof node === "string" ? node : (node?.children ?? []).map(textOf).join(" ");
}
function findById(node: any, id: string): any {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const found = findById(child, id);
    if (found) return found;
  }
  return null;
}
function rowsOf(node: any): any[] {
  return node?.id?.match(/^wt-\d+$/) ? [node] : (node?.children ?? []).flatMap(rowsOf);
}

type HarnessOpts = {
  props?: Record<string, any>;
  exec?: (command: string, args: string[], options: any) => Promise<any>;
  h2?: (args: string[], options?: any) => Promise<any>;
  agents?: any[];
  terminals?: any[];
  shared?: Record<string, any>;
  language?: string;
};

function harness(focusedMachine: string | null = null, raw: string | null = null, opts: HarnessOpts = {}) {
  let spaceList: any[] = [];
  let paneList: any[] = [];
  const reads = { spaces: 0, panes: 0 };
  const writes: unknown[] = [];
  const h2Calls: string[][] = [];
  const destinations: (string | null)[] = [];
  const executions: any[] = [];
  let closed = 0;
  const propsObj = { overlay: "overlay", ...(opts.props ?? {}) };
  const globals = {
    View: class {}, div: element, v_flex: element, h_flex: element,
    Input: { new: element },
    InputState: { new: () => ({ on() {}, focus() {}, value: () => "", set_value() {} }) },
    Scrollbar: { vertical: element }, theme: () => ({}),
    home: () => "/home/user",
    appHome: () => "/app", readTextFile: async () => raw,
    settings: () => ({ language: opts.language ?? "en" }),
    spaces: () => { reads.spaces++; return structuredClone(spaceList); },
    panes: () => { reads.panes++; return structuredClone(paneList); },
    agents: () => structuredClone(opts.agents ?? []),
    terminals: () => structuredClone(opts.terminals ?? []),
    shared: (key: string) => structuredClone(opts.shared?.[key] ?? null),
    normalizePath,
    resolveWorktreeAgents,
    samePath,
    // git plumbing now lives in git_helpers.js; build it over this harness's
    // recording exec answerer so fixtures answer the same calls the app makes.
    ...(() => {
      const execShim = async (command: string, args: string[], options: any) => {
        executions.push({ command, args, ...options });
        if (opts.exec) return opts.exec(command, args, options);
        return { code: 0, stdout: "", stderr: "" };
      };
      return new Function("exec", "normalizePath", "samePath", `${gitHelpersSource}; return { git, isManagedWorkerWorktreePath, isWorktreeAlreadyRemoved, repoOf, submodules, currentBranch, isBranchUnmerged };`)(execShim, normalizePath, samePath);
    })(),
    h2: async (args: string[], options?: any) => {
      h2Calls.push(args);
      if (opts.h2) return opts.h2(args, options);
      return { code: 0, stdout: "{}", stderr: "" };
    },
    props: () => propsObj, closeOverlay: () => { closed++; },
    run: (command: string, args: any) => {
      writes.push([command, args]);
      if (command === "space.new") destinations.push(args.machine === "" ? null : args.machine ?? focusedMachine);
    },
    exec: async (command: string, args: string[], options: any) => {
      executions.push({ command, args, ...options });
      if (opts.exec) return opts.exec(command, args, options);
      return { code: 0, stdout: "", stderr: "" };
    },
  };
  const { Worktree, root } = new Function(...Object.keys(globals), `${source}; return { Worktree, root };`)(...Object.values(globals));
  const worktree = new Worktree();
  Object.assign(worktree, { opening: true, text: "", at: 0, repo: { name: "repo" }, userHome: "/home/user", root: "/home/user/.herdr/worktrees" });
  return {
    worktree, root, reads, writes, h2Calls, destinations, executions,
    closed: () => closed,
    snapshot: (spaces: unknown[], panes: unknown[]) => { spaceList = spaces; paneList = panes; },
  };
}

test("open render reads spaces and panes once and refreshes both on the next render", () => {
  const { worktree, reads, snapshot } = harness();
  worktree.list = Array.from({ length: 80 }, (_, i) => ({ path: `/repo/wt-${i}`, branch: `branch-${i}`, at: 0 }));
  const spaces = worktree.list.map((c: any, i: number) => ({ id: `s${i}`, tabs: [{ id: `tab${i}` }] }));
  const panes = worktree.list.map((c: any, i: number) => ({ tab: `tab${i}`, cwd: `${c.path}/src` }));
  snapshot(spaces, panes);
  const first = rowsOf(worktree.render({}).node);
  expect(reads).toEqual({ spaces: 1, panes: 1 });
  expect(first).toHaveLength(80);
  for (let i = 0; i < first.length; i++) {
    expect(textOf(first[i])).toContain(`branch-${i}`);
    expect(textOf(first[i])).toContain(" open ");
  }
  snapshot(spaces.slice(0, -1), panes.map((p: any, i: number) => i === 0 ? { ...p, cwd: "/elsewhere" } : p));
  const second = rowsOf(worktree.render({}).node);
  expect(reads).toEqual({ spaces: 2, panes: 2 });
  expect(textOf(second[0])).not.toContain(" open ");
  expect(textOf(second[79])).not.toContain(" open ");
  expect(textOf(second[1])).toContain(" open ");
});

test("open clicks read fresh snapshots once and select an existing space or create one", () => {
  const { worktree, reads, writes, snapshot } = harness();
  const checkout = { path: "/repo/worktree", branch: "branch", at: 0 };
  worktree.list = [checkout];
  snapshot([], []);
  worktree.render({});
  snapshot([{ id: "existing", tabs: [{ id: "tab" }] }], [{ tab: "tab", cwd: checkout.path }]);
  worktree.open(checkout);
  expect(reads).toEqual({ spaces: 2, panes: 2 });
  expect(writes).toEqual([["space.select", { id: "existing" }]]);
  snapshot([], []);
  worktree.open(checkout);
  expect(reads).toEqual({ spaces: 3, panes: 3 });
  expect(writes[1]).toEqual(["space.new", { folder: checkout.path, machine: "" }]);
  worktree.open(undefined);
  expect(reads).toEqual({ spaces: 3, panes: 3 });
});

for (const on of [undefined, null, "server"]) {
  for (const focused of [null, "server"]) {
    test(`create and open stay on ${on ?? "local"} while ${focused ?? "local"} is focused`, async () => {
      const { worktree, destinations, executions } = harness(focused);
      Object.assign(worktree, {
        on, text: "feature", repo: { name: "repo", main: "/repo", top: "/repo" }, list: [],
      });
      expect(await worktree.create()).toBe("");
      expect(executions).toHaveLength(2);
      expect(executions.every(e => (e.on ?? null) === (on ?? null))).toBe(true);
      expect(executions[1].args).toEqual(["worktree", "add", "/home/user/.herdr/worktrees/repo/feature", "feature"]);
      worktree.open({ path: "/repo/existing" });
      expect(destinations).toEqual([on ?? null, on ?? null]);
    });
  }
}

for (const [branch, folder] of [
  ["음악수행", "음악수행"], ["쪼지학", "쪼지학"],
  ["हिन्दी", "हिन्दी"], ["हिंदी", "हिंदी"],
  ["का", "का"], ["कि", "कि"],
  ["বাংলা", "বাংলা"],
  ["feature/हिन्दी", "feature-हिन्दी"],
  ["feature/음악수행-１２٣", "feature-음악수행-１２٣"],
  ["음악수행".normalize("NFD"), "음악수행"],
  ["feature/ASCII_1.2--fix", "feature-ASCII_1.2--fix"],
]) {
  test(`branch ${branch} uses folder ${folder}`, async () => {
    const { worktree, executions, writes } = harness();
    Object.assign(worktree, { text: branch, repo: { name: "repo", main: "/repo", top: "/repo" } });
    expect(await worktree.create()).toBe("");
    const path = `/home/user/.herdr/worktrees/repo/${folder}`;
    expect(executions[1].args).toEqual(["worktree", "add", path, branch]);
    expect(writes[0][1].folder).toBe(path);
  });
}

test("symbol-only branches get stable distinct non-empty folders", async () => {
  const folders: string[] = [];
  for (const branch of ["🎵", "🎶", "🎵"]) {
    const { worktree, executions } = harness();
    Object.assign(worktree, { text: branch, repo: { name: "repo", main: "/repo", top: "/repo" } });
    expect(await worktree.create()).toBe("");
    const path = executions[1].args[2];
    expect(path).toMatch(/\/repo\/branch-[0-9a-f]{8}$/);
    folders.push(path);
  }
  expect(folders[0]).toBe(folders[2]);
  expect(folders[0]).not.toBe(folders[1]);
});

test("space matching keeps deepest checkout, machine, live-folder and fallback rules", () => {
  const { worktree, reads, writes, snapshot } = harness();
  const paths = ["C:/repo", "C:/repo/nested", "C:/repo/fallback", "C:/repo-other"];
  worktree.list = paths.map(path => ({ path }));
  snapshot([
    { id: "remote", machine: "server", folder: paths[0] },
    { id: "nested", folder: paths[0], tabs: [{ id: "tab" }] },
    { id: "fallback", folder: paths[2] },
    { id: "other", folder: paths[3] },
  ], [
    { tab: "tab" },
    { tab: "tab", cwd: "C:\\repo\\nested\\src" },
    { tab: "tab", cwd: paths[0] },
  ]);
  for (const checkout of worktree.list) worktree.open(checkout);
  expect(writes).toEqual([
    ["space.new", { folder: paths[0], machine: "" }],
    ["space.select", { id: "nested" }],
    ["space.select", { id: "fallback" }],
    ["space.select", { id: "other" }],
  ]);
  worktree.on = "server";
  worktree.open(worktree.list[0]);
  expect(writes[4]).toEqual(["space.select", { id: "remote" }]);
  expect(reads).toEqual({ spaces: 5, panes: 5 });
});

test("configured roots drive both the checkout and its space, expanding the target home", async () => {
  for (const [directory, userHome, on, expected] of [
    [undefined, "/home/user", null, "/home/user/.herdr/worktrees"],
    ["~/Developer/worktrees", "/home/remote", "server", "/home/remote/Developer/worktrees"],
    ["/srv/worktrees/", "/home/remote", "server", "/srv/worktrees"],
    ["C:\\Developer\\Work Trees\\", "C:\\Users\\user", null, "C:/Developer/Work Trees"],
    ["~\\Developer\\worktrees", "C:\\Users\\user", "server", "C:/Users/user/Developer/worktrees"],
    ["~", "/home/user", null, "/home/user"],
    ["/", "/home/user", null, ""],
  ] as const) {
    const { worktree, root, executions, writes } = harness(null, JSON.stringify({ worktrees: { directory } }));
    Object.assign(worktree, { opening: false, on, userHome, text: "feature/new", repo: { name: "repo", main: "/repo", top: "/repo" }, root: await root(userHome) });
    const folder = `${expected}/repo/feature-new`;
    expect(await worktree.create()).toBe("");
    expect(executions[1].args).toEqual(["worktree", "add", folder, "feature/new"]);
    expect(executions[1].on).toBe(on);
    expect(writes).toEqual([["space.new", { folder, machine: on ?? "", tab: undefined, argv: undefined }]]);
    expect(textOf(worktree.render({}).node)).toContain(`${expected.replace(userHome.replace(/\\/g, "/"), "~")}/repo/`);
  }
});

test("missing settings keep the old location, while invalid directories cannot create elsewhere", async () => {
  expect(await harness().root("/home/user")).toBe("/home/user/.herdr/worktrees");
  for (const directory of ["", "   ", 42, {}, "relative/worktrees", "C:relative"]) {
    const { root } = harness(null, JSON.stringify({ worktrees: { directory } }));
    await expect(root("/home/user")).rejects.toThrow("worktrees.directory");
  }
  await expect(harness(null, "{").root("/home/user")).rejects.toThrow();
});

const gitEnv = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_AUTHOR_NAME: "Test",
  GIT_AUTHOR_EMAIL: "test@example.com",
  GIT_COMMITTER_NAME: "Test",
  GIT_COMMITTER_EMAIL: "test@example.com",
};

function runGitSync(cwd: string, ...args: string[]) {
  const r = Bun.spawnSync(["git", ...args], { cwd, env: gitEnv });
  if (r.exitCode !== 0) throw new Error(`git ${args.join(" ")} failed: ${r.stderr.toString()}`);
  return r.stdout.toString().trim();
}

async function execRealGit(_command: string, args: string[], { cwd }: { cwd: string }) {
  const r = Bun.spawnSync(["git", ...args], { cwd, env: gitEnv });
  return { code: r.exitCode, stdout: r.stdout.toString(), stderr: r.stderr.toString() };
}

async function initRemoveDialog(folder: string, opts: { language?: string; exec?: HarnessOpts["exec"] } = {}) {
  const tasks: Promise<unknown>[] = [];
  let notified = 0;
  const cx = {
    focus_handle: () => ({ focus() {} }),
    timer: { after(_ms: number, fn: () => void) { fn(); } },
    notify() { notified++; },
    stop_propagation() {},
    spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
  };
  const h = harness(null, null, {
    props: { space: "wt-space", action: "remove" },
    language: opts.language ?? "en",
    exec: opts.exec ?? execRealGit,
  });
  h.snapshot([{ id: "wt-space", name: "feat-demo", folder }], []);
  h.worktree.init({}, cx);
  await Promise.all(tasks);
  return { ...h, cx, tasks, notified: () => notified };
}

test("remove dialog asks whether to also delete the branch, toggles via click and Space, and supports zh-CN", async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "herdr-wt-ui-")));
  try {
    const repo = join(dir, "repo");
    const wt = join(dir, "wt-topic");
    mkdirSync(repo);
    runGitSync(repo, "init", "-b", "main");
    runGitSync(repo, "commit", "--allow-empty", "-m", "init");
    runGitSync(repo, "worktree", "add", "-b", "feat/topic", wt);

    const en = await initRemoveDialog(wt, { language: "en" });
    expect(en.worktree.branch).toBe("feat/topic");
    expect(en.worktree.deleteBranch).toBe(false);
    expect(en.worktree.branchUnmerged).toBe(false);

    const initialTree = en.worktree.render({}).node;
    expect(textOf(initialTree)).toContain('Also delete local branch "feat/topic"');
    expect(textOf(initialTree)).toContain('Local branch "feat/topic" will be kept.');
    expect(textOf(findById(initialTree, "wt-confirm"))).toContain("Remove worktree");

    findById(initialTree, "wt-delete-branch").onClick({}, en.cx);
    expect(en.worktree.deleteBranch).toBe(true);
    const checkedTree = en.worktree.render({}).node;
    expect(textOf(checkedTree)).toContain('deletes local branch "feat/topic"');
    expect(textOf(findById(checkedTree, "wt-confirm"))).toContain("Remove & delete branch");

    en.worktree.key({ key: "space" }, en.cx);
    expect(en.worktree.deleteBranch).toBe(false);

    const zh = await initRemoveDialog(wt, { language: "zh-CN" });
    const zhTree = zh.worktree.render({}).node;
    expect(textOf(zhTree)).toContain("移除工作树「feat-demo」？");
    expect(textOf(zhTree)).toContain("同步删除本地分支「feat/topic」");
    expect(textOf(findById(zhTree, "wt-confirm"))).toContain("移除工作树");
    findById(zhTree, "wt-delete-branch").onClick({}, zh.cx);
    expect(textOf(findById(zh.worktree.render({}).node, "wt-confirm"))).toContain("移除并删除分支");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("removing a worktree keeps the branch by default and deletes it when requested", async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "herdr-wt-rm-")));
  try {
    const repo = join(dir, "repo");
    mkdirSync(repo);
    runGitSync(repo, "init", "-b", "main");
    runGitSync(repo, "commit", "--allow-empty", "-m", "base");

    // 1. Default (deleteBranch = false): keeps the branch.
    const wtKeep = join(dir, "wt-keep");
    runGitSync(repo, "worktree", "add", "-b", "feat/keep", wtKeep);
    const keep = await initRemoveDialog(wtKeep);
    expect(await keep.worktree.remove()).toBe("");
    expect(existsSync(wtKeep)).toBe(false);
    expect(keep.writes).toEqual([["space.close", { id: "wt-space", confirmed: true }]]);
    expect(runGitSync(repo, "branch", "--list", "feat/keep")).toContain("feat/keep");

    // 2. Merged branch with deleteBranch = true: deletes with -d.
    const wtMerged = join(dir, "wt-merged");
    runGitSync(repo, "worktree", "add", "-b", "feat/merged", wtMerged);
    const merged = await initRemoveDialog(wtMerged);
    merged.worktree.toggleDeleteBranch(merged.cx);
    expect(merged.worktree.deleteBranch).toBe(true);
    expect(merged.worktree.branchUnmerged).toBe(false);
    expect(await merged.worktree.remove()).toBe("");
    expect(existsSync(wtMerged)).toBe(false);
    expect(runGitSync(repo, "branch", "--list", "feat/merged")).toBe("");
    expect(merged.executions.some((e) => e.args[0] === "branch" && e.args[1] === "-d" && e.args[3] === "feat/merged")).toBe(true);

    // 3. Unmerged branch with deleteBranch = true: warns and force-deletes with -D.
    const wtUnmerged = join(dir, "wt-unmerged");
    runGitSync(repo, "worktree", "add", "-b", "feat/unmerged", wtUnmerged);
    writeFileSync(join(wtUnmerged, "note.txt"), "wip\n");
    runGitSync(wtUnmerged, "add", "note.txt");
    runGitSync(wtUnmerged, "commit", "-m", "unmerged work");
    const unmerged = await initRemoveDialog(wtUnmerged);
    expect(unmerged.worktree.branchUnmerged).toBe(true);
    expect(textOf(unmerged.worktree.render({}).node)).toContain("Unmerged");
    unmerged.worktree.toggleDeleteBranch(unmerged.cx);
    expect(await unmerged.worktree.remove()).toBe("");
    expect(existsSync(wtUnmerged)).toBe(false);
    expect(runGitSync(repo, "branch", "--list", "feat/unmerged")).toBe("");
    expect(unmerged.executions.some((e) => e.args[0] === "branch" && e.args[1] === "-D" && e.args[3] === "feat/unmerged")).toBe(true);

    // 4. Branch gains an unmerged commit after dialog opened: warns once before deleting.
    const wtRace = join(dir, "wt-race");
    runGitSync(repo, "worktree", "add", "-b", "feat/race", wtRace);
    const race = await initRemoveDialog(wtRace);
    expect(race.worktree.branchUnmerged).toBe(false);
    race.worktree.toggleDeleteBranch(race.cx);
    writeFileSync(join(wtRace, "late.txt"), "late commit\n");
    runGitSync(wtRace, "add", "late.txt");
    runGitSync(wtRace, "commit", "-m", "late");
    const warning = await race.worktree.remove();
    expect(warning).toContain("changed since this opened");
    expect(existsSync(wtRace)).toBe(true);
    expect(race.worktree.branchUnmerged).toBe(true);
    expect(await race.worktree.remove()).toBe("");
    expect(existsSync(wtRace)).toBe(false);
    expect(runGitSync(repo, "branch", "--list", "feat/race")).toBe("");

    // 5. Detached HEAD: no branch delete option shown, removes cleanly.
    const wtDetached = join(dir, "wt-detached");
    runGitSync(repo, "worktree", "add", "--detach", wtDetached);
    const detached = await initRemoveDialog(wtDetached);
    expect(detached.worktree.branch).toBeNull();
    expect(findById(detached.worktree.render({}).node, "wt-delete-branch")).toBeNull();
    expect(await detached.worktree.remove()).toBe("");
    expect(existsSync(wtDetached)).toBe(false);
    expect(detached.executions.some((e) => e.args[0] === "branch")).toBe(false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("if branch deletion fails after worktree removal, retry only deletes the branch without re-running worktree remove", async () => {
  const calls: string[][] = [];
  const h = await initRemoveDialog("/repo-wt", {
    exec: async (_cmd, args) => {
      calls.push(args);
      if (args.includes("--show-toplevel")) return { code: 0, stdout: "/repo-wt\n", stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/wt\n", stderr: "" };
      if (args[0] === "symbolic-ref") return { code: 0, stdout: "feat/retry\n", stderr: "" };
      if (args[0] === "show-ref") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "merge-base") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "branch" && args[1] === "-d") return { code: 1, stdout: "", stderr: "error: the branch 'feat/retry' is not fully merged." };
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  h.worktree.toggleDeleteBranch(h.cx);
  calls.length = 0;

  const firstErr = await h.worktree.remove();
  expect(firstErr).toContain("not fully merged");
  expect(h.worktree.worktreeRemoved).toBe(true);
  expect(h.worktree.branchUnmerged).toBe(true);
  expect(calls.filter((a) => a[0] === "worktree" && a[1] === "remove")).toHaveLength(1);
  expect(textOf(findById(h.worktree.render({}).node, "wt-confirm"))).toContain("Force delete branch");

  calls.length = 0;
  expect(await h.worktree.remove()).toBe("");
  expect(calls).toEqual([["branch", "-D", "--", "feat/retry"]]);
});

test("Open worktree dialog excludes daemon-owned Pair/Drove worktrees while keeping user worktrees", async () => {
  const porcelain = [
    "worktree /repo",
    "HEAD 1111111",
    "branch refs/heads/main",
    "",
    "worktree /home/user/.local/state/herdr2/default/pair/pair/worktrees/herdr2-wt-123-abc",
    "HEAD 1111111",
    "detached",
    "",
    "worktree /home/user/.local/state/herdr2/default/drove/worktrees/herdr2-wt-456-def",
    "HEAD 1111111",
    "detached",
    "",
    "worktree /home/user/.local/state/herdr2/default/drove/worktrees/run_42/herdr2-wt-789-ghi",
    "HEAD 1111111",
    "detached",
    "",
    "worktree /home/user/.local/state/herdr2/worktrees/forks/repo-fk1",
    "HEAD 1111111",
    "branch refs/heads/herdr/fork-fk1",
    "",
    "worktree /home/user/.herdr/worktrees/repo/feat-demo",
    "HEAD 1111111",
    "branch refs/heads/feat/demo",
  ].join("\n");
  const tasks: Promise<unknown>[] = [];
  const cx = {
    focus_handle: () => ({ focus() {} }),
    timer: { after(_ms: number, fn: () => void) { fn(); } },
    notify() {},
    stop_propagation() {},
    spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
  };
  const { worktree } = harness(null, null, {
    props: { action: "open", folder: "/repo" },
    exec: async (_cmd, args) => {
      if (args.includes("--show-toplevel")) return { code: 0, stdout: "/repo\n", stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args[0] === "worktree" && args[1] === "list") return { code: 0, stdout: porcelain, stderr: "" };
      if (args[0] === "for-each-ref") return { code: 0, stdout: "main\t100\nfeat/demo\t200\nherdr/fork-fk1\t150\n", stderr: "" };
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  worktree.init({}, cx);
  await Promise.all(tasks);
  expect((worktree.list ?? []).map((c: any) => c.path)).toEqual([
    "/repo",
    "/home/user/.herdr/worktrees/repo/feat-demo",
    "/home/user/.local/state/herdr2/worktrees/forks/repo-fk1",
  ]);
});

test("Remove worktree dialog refuses removing daemon-owned Pair/Drove worktrees", async () => {
  const pairWt = "/home/user/.local/state/herdr2/default/pair/worktrees/herdr2-wt-123-abc";
  const calls: string[][] = [];
  const h = await initRemoveDialog(pairWt, {
    exec: async (_cmd, args) => {
      calls.push(args);
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${pairWt}\n`, stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/wt\n", stderr: "" };
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  const tree = h.worktree.render({}).node;
  expect(findById(tree, "wt-confirm")).toBeNull();
  expect(textOf(tree)).toContain("daemon-managed Pair/Drove isolated worktree");
  calls.length = 0;
  const err = await h.worktree.remove();
  expect(err).toContain("Managed Pair/Drove worktrees cannot be removed");
  expect(calls.filter((a) => a[0] === "worktree" && a[1] === "remove")).toHaveLength(0);
});

test("Remove worktree dialog permanently removes corresponding agents, worktree, and unmerged branch when requested", async () => {
  const wtDir = "/home/user/.herdr/worktrees/repo/bad-try";
  const gitCalls: string[][] = [];
  const h = harness(null, null, {
    language: "zh-CN",
    props: { action: "remove", folder: wtDir, deleteBranch: true, removeAgents: true },
    agents: [
      { address: "a1", space: "sp-main", acp: true, title: "Main" },
      { address: "a9", space: "sp-main", acp: true, title: "Bad Try" },
    ],
    terminals: [
      { address: "a1", state: "live", acp: true, cwd: "/repo", labels: {} },
      { address: "a9", state: "live", acp: true, cwd: wtDir, lineage: { worktree_path: wtDir }, labels: {} },
    ],
    exec: async (_cmd, args) => {
      gitCalls.push(args);
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${wtDir}\n`, stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/bad-try\n", stderr: "" };
      if (args.includes("symbolic-ref")) return { code: 0, stdout: "bad-try\n", stderr: "" };
      if (args.includes("show-ref")) return { code: 0, stdout: "", stderr: "" };
      if (args.includes("merge-base")) return { code: 1, stdout: "", stderr: "" };
      if (args.includes("rev-parse") && args.some((a) => a.includes("@{upstream}"))) return { code: 1, stdout: "", stderr: "" };
      if (args.includes("status")) return { code: 0, stdout: " M file.ts\n", stderr: "" };
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  const tasks: Promise<unknown>[] = [];
  const cx = {
    focus_handle: () => ({ focus() {} }),
    notify() {},
    timer: { after() {} },
    spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
  };
  h.worktree.init({}, cx);
  await Promise.all(tasks);

  const tree = h.worktree.render({}).node;
  expect(textOf(findById(tree, "wt-remove-agents-notice"))).toContain("1 个对应智能体（a9，不进回收站）");
  expect(textOf(findById(tree, "wt-confirm"))).toContain("移除工作树、分支及智能体");

  const err = await h.worktree.remove();
  expect(err).toBe("");
  expect(h.h2Calls).toEqual([["kill", "a9"], ["rm", "a9"]]);
  expect(h.writes).toContainEqual(["agent.purge", { terminal: "a9", confirmed: true }]);
  expect(gitCalls.some((a) => a[0] === "worktree" && a[1] === "remove" && a.includes("--force") && a.includes(wtDir))).toBe(true);
  expect(gitCalls.some((a) => a[0] === "branch" && a[1] === "-D" && a.includes("bad-try"))).toBe(true);
});

test("Remove worktree kills agents before git worktree remove and runs h2 rm after so session worktree cleanup does not race", async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "herdr-wt-session-rm-")));
  try {
    const repo = join(dir, "repo");
    mkdirSync(repo);
    runGitSync(repo, "init", "-b", "main");
    runGitSync(repo, "commit", "--allow-empty", "-m", "base");

    const wtDir = join(dir, "herdr2-9d57deaadcefc06d5260dc4c9034ef15");
    const branch = "herdr2/session/herdr2-9d57deaadcefc06d5260dc4c9034ef15";
    runGitSync(repo, "worktree", "add", "-b", branch, wtDir);

    const events: string[] = [];
    const h = harness(null, null, {
      language: "zh-CN",
      props: { action: "remove", folder: wtDir, deleteBranch: true, removeAgents: true },
      agents: [{ address: "a9", space: "sp-wt", acp: true, title: "Session" }],
      terminals: [{ address: "a9", state: "live", acp: true, cwd: wtDir, lineage: { worktree_path: wtDir }, labels: {} }],
      h2: async (args) => {
        events.push(`h2:${args[0]}`);
        // Simulate herdr-core's cleanup_session_worktree_safe: if the worktree still exists
        // when `h2 rm` runs, core removes both the worktree and the merged branch.
        if (args[0] === "rm" && existsSync(wtDir)) {
          runGitSync(repo, "worktree", "remove", wtDir);
          runGitSync(repo, "branch", "-d", branch);
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
      exec: async (cmd, args, options) => {
        if (args[0] === "worktree" && args[1] === "remove") events.push("git:worktree-remove");
        if (args[0] === "branch") events.push(`git:branch:${args[1]}`);
        const proc = Bun.spawnSync([cmd, ...args], { cwd: options.cwd, stdout: "pipe", stderr: "pipe" });
        return {
          code: proc.exitCode,
          stdout: Buffer.from(proc.stdout).toString("utf8"),
          stderr: Buffer.from(proc.stderr).toString("utf8"),
        };
      },
    });
    const tasks: Promise<unknown>[] = [];
    const cx = {
      focus_handle: () => ({ focus() {} }),
      notify() {},
      timer: { after() {} },
      spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
    };
    h.worktree.init({}, cx);
    await Promise.all(tasks);

    expect(await h.worktree.remove()).toBe("");
    expect(existsSync(wtDir)).toBe(false);
    expect(runGitSync(repo, "branch", "--list", branch)).toBe("");
    expect(events).toEqual(["h2:kill", "git:worktree-remove", "h2:rm", "git:branch:-d"]);
    expect(h.writes).toContainEqual(["agent.purge", { terminal: "a9", confirmed: true }]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Remove worktree preserves local branch when deleteBranch is unchecked on a merged session worktree", async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "herdr-wt-session-keep-")));
  try {
    const repo = join(dir, "repo");
    mkdirSync(repo);
    runGitSync(repo, "init", "-b", "main");
    runGitSync(repo, "commit", "--allow-empty", "-m", "base");

    const wtDir = join(dir, "herdr2-keep-branch");
    const branch = "herdr2/session/herdr2-keep-branch";
    runGitSync(repo, "worktree", "add", "-b", branch, wtDir);

    const h = harness(null, null, {
      language: "zh-CN",
      props: { action: "remove", folder: wtDir, deleteBranch: false, removeAgents: true },
      agents: [{ address: "a10", space: "sp-wt", acp: true, title: "Session" }],
      terminals: [{ address: "a10", state: "live", acp: true, cwd: wtDir, lineage: { worktree_path: wtDir }, labels: {} }],
      h2: async (args) => {
        if (args[0] === "rm" && existsSync(wtDir)) {
          runGitSync(repo, "worktree", "remove", wtDir);
          runGitSync(repo, "branch", "-d", branch);
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
      exec: async (cmd, args, options) => {
        const proc = Bun.spawnSync([cmd, ...args], { cwd: options.cwd, stdout: "pipe", stderr: "pipe" });
        return {
          code: proc.exitCode,
          stdout: Buffer.from(proc.stdout).toString("utf8"),
          stderr: Buffer.from(proc.stderr).toString("utf8"),
        };
      },
    });
    const tasks: Promise<unknown>[] = [];
    const cx = {
      focus_handle: () => ({ focus() {} }),
      notify() {},
      timer: { after() {} },
      spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
    };
    h.worktree.init({}, cx);
    await Promise.all(tasks);

    expect(await h.worktree.remove()).toBe("");
    expect(existsSync(wtDir)).toBe(false);
    expect(runGitSync(repo, "branch", "--list", branch)).toContain(branch);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Remove worktree succeeds cleanly when worktree or branch is already gone (even with localized git errors)", async () => {
  const wtDir = "/home/user/.local/state/herdr2/default/worktrees/sessions/herdr2-gone";
  const branch = "herdr2/session/herdr2-gone";
  let removed = false;
  const h = await initRemoveDialog(wtDir, {
    language: "zh-CN",
    props: { action: "remove", folder: wtDir, deleteBranch: true, removeAgents: true },
    exec: async (_cmd, args) => {
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${wtDir}\n`, stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/herdr2-gone\n", stderr: "" };
      if (args[0] === "symbolic-ref") return { code: 0, stdout: `${branch}\n`, stderr: "" };
      if (args[0] === "show-ref") return removed ? { code: 1, stdout: "", stderr: "" } : { code: 0, stdout: "", stderr: "" };
      if (args[0] === "merge-base") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "worktree" && args[1] === "remove") {
        removed = true;
        return { code: 128, stdout: "", stderr: `fatal: '${wtDir}' 不是一个工作区` };
      }
      if (args[0] === "worktree" && args[1] === "list") {
        return { code: 0, stdout: "worktree /repo\nHEAD 1111111\nbranch refs/heads/main\n", stderr: "" };
      }
      if (args[0] === "branch" && args[1] === "-d") {
        return { code: 1, stdout: "", stderr: `error: 未找到分支 '${branch}'。` };
      }
      return { code: 0, stdout: "", stderr: "" };
    },
  });

  expect(await h.worktree.remove()).toBe("");
  expect(h.worktree.worktreeRemoved).toBe(true);
});

test("Remove worktree handles localized Chinese unmerged branch error on branch -d", async () => {
  const wtDir = "/repo-wt-zh";
  let unmerged = false;
  const h = await initRemoveDialog(wtDir, {
    language: "zh-CN",
    exec: async (_cmd, args) => {
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${wtDir}\n`, stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/wt\n", stderr: "" };
      if (args[0] === "symbolic-ref") return { code: 0, stdout: "feat/zh\n", stderr: "" };
      if (args[0] === "show-ref") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "merge-base") return { code: unmerged ? 1 : 0, stdout: "", stderr: "" };
      if (args[0] === "rev-parse" && args.some((a) => a.includes("@{upstream}"))) return { code: 1, stdout: "", stderr: "" };
      if (args[0] === "branch" && args[1] === "-d") {
        unmerged = true;
        return { code: 1, stdout: "", stderr: "error: 分支 'feat/zh' 没有完全合并。" };
      }
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  h.worktree.toggleDeleteBranch(h.cx);

  const err = await h.worktree.remove();
  expect(err).toContain("尚未完全合并");
  expect(h.worktree.worktreeRemoved).toBe(true);
  expect(h.worktree.branchUnmerged).toBe(true);
  expect(await h.worktree.remove()).toBe("");
});

test("Remove worktree skips agent.purge when agent already vanished after kill and runs agent.purge before h2 rm otherwise", async () => {
  const wtDir = "/home/user/.local/state/herdr2/default/worktrees/sessions/herdr2-toast-check";
  const branch = "herdr2/session/herdr2-toast-check";
  const agentList: any[] = [
    { address: "t11", space: "sp-main", acp: false, title: "CLI session" },
    { address: "a12", space: "sp-main", acp: true, title: "ACP session" },
  ];
  const terminalList: any[] = [
    { address: "t11", state: "live", acp: false, cwd: wtDir, lineage: { worktree_path: wtDir }, labels: {} },
    { address: "a12", state: "live", acp: true, cwd: wtDir, lineage: { worktree_path: wtDir }, labels: {} },
  ];
  const events: string[] = [];
  const h = harness(null, null, {
    language: "zh-CN",
    props: { action: "remove", folder: wtDir, deleteBranch: true, removeAgents: true },
    agents: agentList,
    terminals: terminalList,
    h2: async (args) => {
      events.push(`h2:${args[0]}:${args[1]}`);
      // Simulate PTY agent `t11` exiting on kill and disappearing from live UI immediately.
      if (args[0] === "kill" && args[1] === "t11") {
        agentList.splice(agentList.findIndex((a) => a.address === "t11"), 1);
        terminalList.splice(terminalList.findIndex((t) => t.address === "t11"), 1);
      }
      // Verify `agent.purge` was already queued for `a12` before `h2 rm a12` ran.
      if (args[0] === "rm" && args[1] === "a12") {
        expect(h.writes).toContainEqual(["agent.purge", { terminal: "a12", confirmed: true }]);
      }
      return { code: 0, stdout: "{}", stderr: "" };
    },
    exec: async (_cmd, args) => {
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${wtDir}\n`, stderr: "" };
      if (args.includes("--git-common-dir")) return { code: 0, stdout: "/repo/.git\n", stderr: "" };
      if (args.includes("--absolute-git-dir")) return { code: 0, stdout: "/repo/.git/worktrees/toast\n", stderr: "" };
      if (args[0] === "symbolic-ref") return { code: 0, stdout: `${branch}\n`, stderr: "" };
      if (args[0] === "show-ref") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "merge-base") return { code: 0, stdout: "", stderr: "" };
      if (args[0] === "worktree" && args[1] === "remove") events.push("git:worktree-remove");
      return { code: 0, stdout: "", stderr: "" };
    },
  });
  const tasks: Promise<unknown>[] = [];
  const cx = {
    focus_handle: () => ({ focus() {} }),
    notify() {},
    timer: { after() {} },
    spawn(fn: (acx: any) => Promise<unknown>) { tasks.push(fn(cx)); },
  };
  h.worktree.init({}, cx);
  await Promise.all(tasks);

  expect(await h.worktree.remove()).toBe("");
  // `t11` already disappeared from UI after `h2 kill`, so `agent.purge` must NOT be sent for `t11`.
  expect(h.writes).not.toContainEqual(["agent.purge", { terminal: "t11", confirmed: true }]);
  // `a12` is still present in UI, so `agent.purge` runs for `a12`, and `h2 rm` runs for both.
  expect(h.writes).toContainEqual(["agent.purge", { terminal: "a12", confirmed: true }]);
  expect(events).toEqual([
    "h2:kill:a12",
    "h2:kill:t11",
    "git:worktree-remove",
    "h2:rm:a12",
    "h2:rm:t11",
  ]);
});
