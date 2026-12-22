import { expect, test, beforeEach } from "bun:test";
import { readFile } from "node:fs/promises";
import {
  clearHarnessPairedCache,
  isHarnessRepo,
  pairedCreate,
  pairedRemove,
  pairedStatus,
} from "../defaults/shared/harness_paired.js";
import { normalizePath, resolveWorktreeAgents, samePath } from "../defaults/mods/worktree/merge_model.js";

const source = (await readFile(new URL("../defaults/mods/worktree/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "")
  .replace("export default class Worktree", "class Worktree");

beforeEach(() => {
  clearHarnessPairedCache();
});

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
    const hit = findById(child, id);
    if (hit) return hit;
  }
  return null;
}

type HarnessOpts = {
  language?: string;
  props?: Record<string, any>;
  /** Text returned by `<repo>/bin/harness worktree paired-create` while the provider is untrusted. */
  blockedError?: string;
  /** Non-harness plain git failure message. */
  gitWorktreeError?: string;
  h2?: (args: string[], options?: any) => Promise<any>;
};

function harness(opts: HarnessOpts = {}) {
  const propsObj = { overlay: "ov", action: "new", folder: "/work/h", ...(opts.props ?? {}) };
  const events: any[] = [];
  const h2Calls: string[][] = [];
  const spaceCalls: Array<[string, any]> = [];
  const harnessCalls: Array<{ args: string[]; on?: string }> = [];
  let closed = 0;
  let trusted = false;
  let harnessRepo = opts.gitWorktreeError === undefined;
  const execMock = async (command: string, args: string[], execOpts: any = {}) => {
    if (command === "sh" && args[0] === "-c") {
      return { code: 0, stdout: "/home/remote", stderr: "" };
    }
    if (command === "git" && args[0] === "cat-file") {
      return { code: harnessRepo ? 0 : 1, stdout: "", stderr: "" };
    }
    if (command === "git" && args[0] === "show-ref") {
      return { code: 1, stdout: "", stderr: "" };
    }
    if (command === "git" && args[0] === "worktree" && args[1] === "add") {
      if (opts.gitWorktreeError !== undefined) {
        return { code: 1, stdout: "", stderr: opts.gitWorktreeError };
      }
      return { code: 0, stdout: "", stderr: "" };
    }
    if (command === "/work/h/bin/harness" && args[1] === "paired-create") {
      harnessCalls.push({ args, on: execOpts.on });
      if (!trusted) {
        const error = opts.blockedError ?? 'WORKTREE_BLOCKED:{"code":"untrusted_workspace_provider","cwd":"/work/h","owner":"/repo owner","config_path":"/home/remote/.config/herdr2/workspace-providers.json","session_owner":false}';
        return { code: 1, stdout: JSON.stringify({ ok: false, error }), stderr: "" };
      }
      return { code: 0, stdout: JSON.stringify({ ok: true, worktree: args[2], branch: "feat/x" }), stderr: "" };
    }
    return { code: 0, stdout: "", stderr: "" };
  };

  const globals: Record<string, any> = {
    View: class {},
    div: element,
    v_flex: element,
    h_flex: element,
    Input: { new: element },
    InputState: { new: () => ({ on() {}, focus() {}, value: () => "", set_value() {} }) },
    Scrollbar: { vertical: () => element() },
    theme: () => ({ blocked: "#f33", muted: "#aaa", dim: "#666", foreground: "#fff", raised: "#333", border: "#444", accent: "#09f", accent_foreground: "#000", solid: "#09f", solid_foreground: "#000" }),
    home: () => "/home/u",
    appHome: () => "/app",
    readTextFile: async () => null,
    settings: () => ({ language: opts.language ?? "en" }),
    spaces: () => [],
    panes: () => [],
    agents: () => [],
    terminals: () => [],
    focused: () => null,
    shared: () => null,
    normalizePath,
    resolveWorktreeAgents,
    samePath,
    isHarnessRepo,
    pairedCreate,
    pairedStatus,
    pairedRemove,
    git: async (cwd: string, args: string[], on: any) => {
      const r = await execMock("git", args, { cwd, on });
      return { ok: r.code === 0, out: (r.stdout ?? "").trim(), err: (r.stderr ?? "").trim(), code: r.code };
    },
    currentBranch: async () => "feat/x",
    isBranchUnmerged: async () => false,
    isManagedWorkerWorktreePath: () => false,
    isWorktreeAlreadyRemoved: () => false,
    repoOf: async () => ({ main: "/work/h", top: "/work/h", name: "h", linked: false }),
    submodules: async () => ({ mods: [], unpushed: [] }),
    h2: async (args: string[], execOpts?: any) => {
      h2Calls.push(args);
      if (opts.h2) return opts.h2(args, execOpts);
      return { code: 0, stdout: "{}", stderr: "" };
    },
    props: () => propsObj,
    closeOverlay: () => { closed++; },
    run: (cmd: string, args: any) => { spaceCalls.push([cmd, args]); },
    exec: execMock,
  };
  const { Worktree } = new Function(...Object.keys(globals), `${source}; return { Worktree };`)(...Object.values(globals));
  const view = new Worktree();
  const tasks: Promise<unknown>[] = [];
  const initCx = {
    focus_handle: () => ({ focus() {} }),
    timer: { after(_ms: number, fn: () => void) { fn(); } },
    notify() {},
    stop_propagation() {},
    spawn(fn: (cx: any) => Promise<unknown>) {
      const p = fn(initCx);
      tasks.push(p);
      return p;
    },
  };
  view.init({}, initCx);
  return {
    view,
    tasks,
    events,
    h2Calls,
    spaceCalls,
    harnessCalls,
    closed: () => closed,
    setTrusted: (v: boolean) => { trusted = v; },
    setHarnessRepo: (v: boolean) => { harnessRepo = v; },
    async flush() { await Promise.all(tasks); await new Promise((r) => setTimeout(r, 0)); },
  };
}

test("untrusted workspace provider renders details and one-click add+retry with --on", async () => {
  const h = harness({
    props: { machine: "wsl", branch: "feat/x" },
    h2: async () => {
      h.setTrusted(true);
      return {
        code: 0,
        stdout: JSON.stringify({
          configPath: "/home/remote/.config/herdr2/workspace-providers.json",
          addedPath: "/repo owner",
          alreadyPresent: false,
          hasHook: true,
          providers: ["/repo owner"],
          entries: [{ path: "/repo owner", exists: true, hasHook: true, canonicalPath: "/repo owner", isCanonical: true }],
        }),
        stderr: "",
      };
    },
  });
  await h.flush();
  expect(h.view.error).toContain("WORKTREE_BLOCKED");
  expect(h.view.trustBlocked).toEqual({
    owner: "/repo owner",
    configPath: "/home/remote/.config/herdr2/workspace-providers.json",
    sessionOwner: false,
  });
  expect(h.closed()).toBe(0);
  expect(h.spaceCalls).toEqual([]);
  expect(h.harnessCalls).toHaveLength(1);

  const tree = h.view.render({}).node;
  expect(findById(tree, "wt-trust-card")).not.toBeNull();
  const text = textOf(tree);
  expect(text).toContain("Add to Allowlist & Retry");
  expect(text).toContain("Allowlist file: /home/remote/.config/herdr2/workspace-providers.json");
  expect(text).toContain("Canonical owner: /repo owner");
  const button = findById(tree, "wt-trust-provider");
  expect(button).not.toBeNull();

  let task: Promise<unknown> | null = null;
  const clickCx = {
    notify() {},
    stop_propagation() {},
    spawn(fn: (cx: any) => Promise<unknown>) {
      task = fn(clickCx);
      return task;
    },
  };
  button.onClick({}, clickCx);
  await task;

  expect(h.h2Calls).toEqual([["worktree", "providers", "add", "/repo owner", "--on", "wsl", "--json"]]);
  expect(h.view.error).toBe("");
  expect(h.view.trustBlocked).toBeNull();
  expect(h.closed()).toBe(1);
  expect(h.harnessCalls).toHaveLength(2);
  expect(h.spaceCalls).toEqual([["space.new", {
    folder: "/home/remote/.herdr/worktrees/h/feat-x",
    machine: "wsl",
    tab: undefined,
    argv: undefined,
  }]]);
});

test("plain-text session provider error parses local paths and shows zh-CN labels", async () => {
  const h = harness({
    language: "zh-CN",
    props: { branch: "feat/x" },
    blockedError:
      "untrusted session workspace provider owner. Review the hook and add /srv/owner to the JSON array in /cfg/workspace-providers.json (review the workspace provider hook)",
    h2: async () => ({ code: 1, stdout: JSON.stringify({ error: { message: "Permission denied" } }), stderr: "" }),
  });
  await h.flush();
  expect(h.view.trustBlocked).toEqual({
    owner: "/srv/owner",
    configPath: "/cfg/workspace-providers.json",
    sessionOwner: true,
  });

  const tree = h.view.render({}).node;
  const text = textOf(tree);
  expect(text).toContain("一键添加配置并重试");
  expect(text).toContain("白名单文件：/cfg/workspace-providers.json");
  expect(text).toContain("规范 Owner 路径：/srv/owner");
  expect(text).toContain("被会话工作区的 Workspace Provider Owner 拦截");

  const button = findById(tree, "wt-trust-provider");
  expect(button).not.toBeNull();
  let task: Promise<unknown> | null = null;
  const clickCx = {
    notify() {},
    stop_propagation() {},
    spawn(fn: (cx: any) => Promise<unknown>) {
      task = fn(clickCx);
      return task;
    },
  };
  button.onClick({}, clickCx);
  await task;
  expect(h.h2Calls).toEqual([["worktree", "providers", "add", "/srv/owner", "--json"]]);
  expect(h.view.error).toBe("Permission denied");
  expect(h.view.trustBlocked).not.toBeNull();
  expect(h.closed()).toBe(0);
  expect(h.spaceCalls).toEqual([]);
  // The failed add keeps the retry button available.
  expect(findById(h.view.render({}).node, "wt-trust-provider")).not.toBeNull();
});

test("non-provider failures do not show the trust card", async () => {
  const h = harness({
    gitWorktreeError: "fatal: branch 'feat/x' already exists",
    props: { branch: "feat/x" },
  });
  h.setHarnessRepo(false);
  await h.flush();
  expect(h.view.error).toContain("already exists");
  expect(h.view.trustBlocked).toBeNull();
  const tree = h.view.render({}).node;
  expect(findById(tree, "wt-trust-card")).toBeNull();
  expect(findById(tree, "wt-trust-provider")).toBeNull();
  expect(textOf(tree)).toContain("already exists");
});
