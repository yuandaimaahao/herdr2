import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { PAIR_SUPPORTED_CLI_KEYS } from "../defaults/shared/pair.js";

const newMenuSource = (await readFile(new URL("../defaults/mods/new-menu/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "")
  .replace("export default class NewMenu", "class NewMenu");

const promptSource = (await readFile(new URL("../defaults/mods/prompt/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "")
  .replace("export default class Prompt", "class Prompt");

function makeElementProxy() {
  const el: any = new Proxy(
    {},
    {
      get: (_, _method) => (..._args: any[]) => el,
    },
  );
  return el;
}

function makeNewMenuElement(): any {
  const node: any = { id: "", children: [] };
  const el: any = new Proxy(node, {
    get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        if (method === "id") node.id = args[0];
        if (method === "on_key_down") node.onKeyDown = args[0];
        if (method === "on_click") node.click = args[0];
        if (method === "bg") node.bg = args[0];
        if (method === "opacity") node.opacity = args[0];
        if (method === "tooltip") node.tooltip = args[0];
        if (method === "cursor_default") node.cursor = "default";
        if (method === "cursor_pointer") node.cursor = "pointer";
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        if (method === "children") node.children.push(...args[0].map((c: any) => c?.node ?? c));
        if (method === "when" && args[0]) args[1](el);
        return el;
      };
    },
  });
  return el;
}

function findNode(node: any, id: string): any {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const hit = findNode(child, id);
    if (hit) return hit;
  }
  return null;
}

function makeNewMenuHarness(mode = "acp", settingsValue: any = { language: "en" }, opts: any = {}) {
  const runs: { name: string; args?: any }[] = [];
  const closed: any[] = [];
  const opens: any[] = [];
  const execCalls: { name: string; args: any[]; cwd?: string; on?: string }[] = [];
  const sharedStore: Record<string, any> = { "new-menu.agent-view": mode, ...(opts.shared ?? {}) };
  const theme = () => new Proxy({}, { get: (_, key) => `#${String(key)}` });
  const inputStates: any[] = [];
  const InputState = {
    new: (opts: any = {}) => {
      let current = String(opts.value ?? "");
      const listeners: Record<string, ((e: any, cx: any) => void)[]> = {};
      const state = {
        placeholder: opts.placeholder ?? "",
        value: () => current,
        set_value: (next: string) => { current = String(next ?? ""); },
        on: (ev: string, fn: (e: any, cx: any) => void) => { (listeners[ev] ??= []).push(fn); },
        emit: (ev: string, e: any = {}, cx: any = { notify() {} }) => {
          for (const fn of listeners[ev] ?? []) fn(e, cx);
        },
        focus: () => {},
      };
      inputStates.push(state);
      return state;
    },
  };
  const Input = { new: () => makeNewMenuElement() };
  const spacesFn = () => opts.spacesValue ?? [{ id: "sp1", active: true, folder: "/repo/app", branch: "main", tabs: [] }];
  const panesFn = () => opts.panesValue ?? [];
  const execFn = typeof opts.exec === "function"
    ? async (name: string, args: any[], o: any = {}) => {
        execCalls.push({ name, args, cwd: o.cwd, on: o.on });
        return opts.exec(name, args, o);
      }
    : undefined;
  const checkingFn = typeof opts.checking === "function" ? opts.checking : undefined;
  const NewMenu = new Function(
    "View",
    "div",
    "svg",
    "image",
    "h_flex",
    "v_flex",
    "InputState",
    "Input",
    "theme",
    "spaces",
    "panes",
    "knownAgents",
    "run",
    "h2",
    "openOverlay",
    "closeOverlay",
    "props",
    "window",
    "keys",
    "shared",
    "setShared",
    "settings",
    "exec",
    "checking",
    "PAIR_SUPPORTED_CLI_KEYS",
    `${newMenuSource}; return NewMenu;`,
  )(
    class {},
    () => makeNewMenuElement(),
    () => makeNewMenuElement(),
    () => makeNewMenuElement(),
    () => makeNewMenuElement(),
    () => makeNewMenuElement(),
    InputState,
    Input,
    theme,
    spacesFn,
    panesFn,
    async () => [],
    (name: string, args?: any) => runs.push({ name, args }),
    async () => ({ code: 0, stdout: "{}", stderr: "" }),
    (o: any) => opens.push(o),
    (id: any) => closed.push(id),
    () => opts.propsValue ?? { overlay: "ov-1" },
    () => ({ platform: "linux" }),
    () => [],
    (k: string) => sharedStore[k],
    (k: string, v: any) => { sharedStore[k] = v; },
    () => settingsValue,
    execFn,
    checkingFn,
    PAIR_SUPPORTED_CLI_KEYS,
  );
  return { NewMenu, runs, closed, opens, execCalls, sharedStore, inputStates };
}

function makePromptHarness(lang = "en") {
  const el = makeElementProxy();
  const theme = () => new Proxy({}, { get: () => "#111111" });
  const mod = new Function(
    "View",
    "div",
    "svg",
    "v_flex",
    "h_flex",
    "InputState",
    "Input",
    "TextareaState",
    "Textarea",
    "run",
    "h2",
    "props",
    "closeOverlay",
    "theme",
    "settings",
    "checking",
    "nextCommand",
    "keys",
    "appWindow",
    `${promptSource}; return { Prompt, polishFallbackMessage };`,
  )(
    class {},
    () => el,
    () => el,
    () => el,
    () => el,
    { new: () => ({ value: () => "", set_selected_range: () => {}, on: () => {}, focus: () => {} }) },
    { new: () => el },
    { new: () => ({ value: () => "", set_auto_grow: () => {}, on: () => {}, focus: () => {} }) },
    { new: () => el },
    () => {},
    async () => ({ code: 0, stdout: "{}", stderr: "" }),
    () => ({ overlay: "ov-prompt" }),
    () => {},
    theme,
    () => ({ language: lang }),
    () => false,
    async () => new Promise(() => {}),
    () => [],
    () => ({ platform: "linux" }),
  );
  return mod;
}

test("new-menu supports built-in TRAE CLI and always launches terminal view", () => {
  const h = makeNewMenuHarness("processing");
  const view = new h.NewMenu();
  const trae = { key: "trae", name: "TRAE CLI", icon: "icons/trae.svg", tint: true, run: ["traex"], installed: true };

  view.launchAgent(trae, { id: "sp1", folder: "/repo/app", tabs: [] }, "processing");
  view.launchAgent(trae, { id: "sp1", folder: "/repo/app", tabs: [] }, "conversation");

  expect(h.runs).toEqual([
    { name: "tab.new", args: { name: "TRAE CLI", space: "sp1", argv: ["traex"], worktree: "off", view: "terminal", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "TRAE CLI", space: "sp1", argv: ["traex"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);
});

test("new-menu supports built-in Qoder CN and always launches terminal view", () => {
  const h = makeNewMenuHarness("processing");
  const view = new h.NewMenu();
  const qodercn = {
    key: "qodercn",
    name: "Qoder CN",
    icon: "icons/qoder.svg",
    tint: true,
    run: ["qoderclicn", "--dangerously-skip-permissions"],
    installed: true,
  };

  view.launchAgent(qodercn, { id: "sp1", folder: "/repo/app", tabs: [] }, "processing");
  view.launchAgent(qodercn, { id: "sp1", folder: "/repo/app", tabs: [] }, "conversation");

  expect(h.runs).toEqual([
    { name: "tab.new", args: { name: "Qoder CN", space: "sp1", argv: ["qoderclicn", "--dangerously-skip-permissions"], worktree: "off", view: "terminal", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "Qoder CN", space: "sp1", argv: ["qoderclicn", "--dangerously-skip-permissions"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);
});

test("new-menu supports built-in CodeBuddy and always launches terminal view", () => {
  const h = makeNewMenuHarness("processing");
  const view = new h.NewMenu();
  const codebuddy = {
    key: "codebuddy",
    name: "CodeBuddy",
    icon: "icons/codebuddy.svg",
    tint: true,
    run: ["codebuddy", "--dangerously-skip-permissions"],
    installed: true,
  };

  view.launchAgent(codebuddy, { id: "sp1", folder: "/repo/app", tabs: [] }, "processing");
  view.launchAgent(codebuddy, { id: "sp1", folder: "/repo/app", tabs: [] }, "conversation");

  expect(h.runs).toEqual([
    { name: "tab.new", args: { name: "CodeBuddy", space: "sp1", argv: ["codebuddy", "--dangerously-skip-permissions"], worktree: "off", view: "terminal", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "CodeBuddy", space: "sp1", argv: ["codebuddy", "--dangerously-skip-permissions"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);
});

test("new-menu worktree options only keep New worktree & Current dir and pass custom worktree_name", () => {
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", folder: "/repo/app", tabs: [] };

  const fallback = makeNewMenuHarness("acp");
  const fallbackView = new fallback.NewMenu();
  fallbackView.launchAgent(agent, space, true);
  fallbackView.launchAgent(agent, space, false);
  expect(fallback.runs.map((r) => [r.args.worktree, r.args.folder, r.args.worktree_name])).toEqual([
    ["off", "/repo/app", undefined],
    ["off", "/repo/app", undefined],
  ]);

  const configured = makeNewMenuHarness("acp", { language: "zh-CN", worktrees: { agentMode: "always" } });
  const configuredView = new configured.NewMenu();
  configuredView.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  const zhTree = configuredView.render()?.node;
  expect(findNode(zhTree, "nm-wt-auto")).toBeNull();
  expect(findNode(zhTree, "nm-wt-always")?.children).toContain("新建 Worktree");
  expect(findNode(zhTree, "nm-wt-off")?.children).toContain("当前目录");
  expect(findNode(zhTree, "nm-wt-name")).not.toBeNull();

  configuredView.wtNameInput.set_value("  feat/custom-wt  ");
  configuredView.launchAgent(agent, space, true);
  configuredView.launchAgent(agent, space, false);
  expect(configured.runs.map((r) => [r.args.worktree, r.args.worktree_name])).toEqual([
    ["always", "feat/custom-wt"],
    ["always", "feat/custom-wt"],
  ]);

  const h = makeNewMenuHarness("acp", { language: "en", worktrees: { agentMode: "always" } });
  const view = new h.NewMenu();
  view.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  view.agents = [];
  const cx = { stop_propagation() {}, notify() {} };
  const tree = view.render();
  expect(findNode(tree?.node, "nm-wt-auto")).toBeNull();
  expect(findNode(tree?.node, "nm-wt-always")?.children).toContain("New worktree");
  expect(findNode(tree?.node, "nm-wt-off")?.children).toContain("Current dir");
  expect(findNode(tree?.node, "nm-wt-name")).not.toBeNull();

  findNode(tree?.node, "nm-wt-off").click({}, cx);
  expect(h.sharedStore["new-menu.worktree-mode"]).toBe("off");
  const offTree = view.render()?.node;
  expect(findNode(offTree, "nm-wt-name")).toBeNull();
  view.wtNameInput.set_value("ignored-in-off-mode");
  view.launchAgent(agent, space, false);
  expect(h.runs.at(-1).args.worktree).toBe("off");
  expect(h.runs.at(-1).args.worktree_name).toBeUndefined();

  findNode(offTree, "nm-wt-always").click({}, cx);
  expect(h.sharedStore["new-menu.worktree-mode"]).toBe("always");
  expect(findNode(view.render()?.node, "nm-wt-name")).not.toBeNull();
  view.wtNameInput.set_value("fix-123");
  view.launchAgent(agent, space, true);
  expect(h.runs.at(-1).args.worktree).toBe("always");
  expect(h.runs.at(-1).args.worktree_name).toBe("fix-123");
});

test("new-menu disables New worktree and launches in the foreground non-Git directory", async () => {
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", active: true, folder: "/repo/app", branch: "main", tabs: [{ id: "tab1", active: true }] };
  const pane = { pane: "p1", tab: "tab1", focused: true, tab_focused: true, cwd: "/tmp/plain", branch: null };
  const h = makeNewMenuHarness("acp", { language: "en", worktrees: { agentMode: "always" } }, {
    spacesValue: [space],
    panesValue: [pane],
    shared: { "new-menu.worktree-mode": "always" },
    exec: async () => ({ code: 128, stdout: "", stderr: "fatal: not a git repository" }),
  });
  const view = new h.NewMenu();
  const tasks: Promise<any>[] = [];
  view.init({}, { focus_handle: () => ({ focus() {} }), spawn: (fn: any) => { tasks.push(fn({ notify() {} })); } });
  await Promise.all(tasks);
  expect(h.execCalls[0]).toEqual({ name: "git", args: ["rev-parse", "--show-toplevel"], cwd: "/tmp/plain", on: undefined });

  const tree = view.render()?.node;
  const always = findNode(tree, "nm-wt-always");
  expect(always.opacity).toBe(0.45);
  expect(always.cursor).toBe("default");
  expect(always.tooltip).toBe("Current directory is not a Git repository");
  expect(findNode(tree, "nm-wt-name")).toBeNull();
  expect(findNode(tree, "nm-wt-off").bg).toBe("#selected");
  expect(findNode(tree, "worktree").click).toBeDefined();

  const cx = { stop_propagation() {}, notify() {} };
  always.click({}, cx);
  expect(h.sharedStore["new-menu.worktree-mode"]).toBe("always");
  findNode(tree, "worktree").click({}, cx);
  expect(h.opens.length).toBe(0);

  view.wtNameInput.set_value("should-not-apply");
  view.launchAgent(agent, space, true);
  view.launchAgent(agent, space, false);
  expect(h.runs.map((r) => [r.args.worktree, r.args.worktree_name, r.args.folder])).toEqual([
    ["off", undefined, "/tmp/plain"],
    ["off", undefined, "/tmp/plain"],
  ]);
});

test("new-menu enables New worktree from git rev-parse for detached HEAD and forwards the machine", async () => {
  const space = { id: "sp1", active: true, folder: "/repo/app", branch: "main", machine: "wsl", tabs: [{ id: "tab1", active: true }] };
  const pane = { pane: "p1", tab: "tab1", focused: true, tab_focused: true, cwd: "/repo/app", branch: null };
  const h = makeNewMenuHarness("acp", { language: "en", worktrees: { agentMode: "always" } }, {
    spacesValue: [space],
    panesValue: [pane],
    shared: { "new-menu.worktree-mode": "off" },
    exec: async () => ({ code: 0, stdout: "/repo/app\n", stderr: "" }),
  });
  const view = new h.NewMenu();
  const tasks: Promise<any>[] = [];
  view.init({}, { focus_handle: () => ({ focus() {} }), spawn: (fn: any) => { tasks.push(fn({ notify() {} })); } });
  await Promise.all(tasks);

  expect(h.execCalls[0]).toEqual({ name: "git", args: ["rev-parse", "--show-toplevel"], cwd: "/repo/app", on: "wsl" });
  const tree = view.render()?.node;
  const always = findNode(tree, "nm-wt-always");
  expect(always.opacity).toBeUndefined();
  expect(always.cursor).toBe("pointer");
  expect(findNode(tree, "nm-wt-name")).toBeNull();

  always.click({}, { stop_propagation() {}, notify() {} });
  expect(h.sharedStore["new-menu.worktree-mode"]).toBe("always");
  expect(findNode(view.render()?.node, "nm-wt-name")).not.toBeNull();
});

test("new-menu launches in the foreground pane directory even when it differs from space.folder", () => {
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", active: true, folder: "/repo/old", branch: "main", tabs: [{ id: "tab1", active: true }] };
  const pane = { pane: "p1", tab: "tab1", focused: true, tab_focused: true, cwd: "/repo/new", branch: "main" };
  const make = (mode: string) => makeNewMenuHarness("acp", { language: "en", worktrees: { agentMode: mode } }, {
    spacesValue: [space],
    panesValue: [pane],
    shared: { "new-menu.worktree-mode": mode },
  });

  for (const mode of ["always", "off"]) {
    const h = make(mode);
    const view = new h.NewMenu();
    view.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
    view.launchAgent(agent, space, true);
    view.launchAgent(agent, space, false);
    expect(h.runs.map((r) => [r.args.worktree, r.args.folder])).toEqual([
      [mode, "/repo/new"],
      [mode, "/repo/new"],
    ]);
  }
});

test("new-menu branches New worktree from space.folder when the foreground pane is a session worktree", () => {
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", active: true, folder: "/repo/main", branch: "main", tabs: [{ id: "tab1", active: true }] };
  const pane = {
    pane: "p1",
    tab: "tab1",
    focused: true,
    tab_focused: true,
    cwd: "/home/u/.local/state/herdr2/default/worktrees/sessions/repo-abc",
    branch: "wt-branch",
  };
  const h = makeNewMenuHarness("acp", { language: "en", worktrees: { agentMode: "always" } }, {
    spacesValue: [space],
    panesValue: [pane],
    shared: { "new-menu.worktree-mode": "always" },
  });
  const view = new h.NewMenu();
  view.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  view.launchAgent(agent, space, true);
  expect(h.runs.at(-1).args.worktree).toBe("always");
  expect(h.runs.at(-1).args.folder).toBe("/repo/main");
});

test("new-menu launches agents from the space origin folder and leaves plain terminals unchanged", () => {
  const h = makeNewMenuHarness("processing");
  const view = new h.NewMenu();
  view.agents = [];
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", folder: "/repo/app", tabs: [{ id: "tb1" }] };
  view.launchAgent(agent, space, "processing");
  expect(h.runs.at(-1)).toEqual({
    name: "tab.new",
    args: { name: "Claude Code", space: "sp1", argv: ["claude"], worktree: "off", view: "terminal", folder: "/repo/app" },
  });
  const cx = { stop_propagation() {}, notify() {} };
  const terminal = findNode(view.render()?.node, "terminal");
  terminal.click({}, cx);
  expect(h.runs.at(-1)).toEqual({ name: "tab.new", args: { space: "sp1" } });
  expect(h.runs.at(-1).args.worktree).toBeUndefined();
});

test("prompt polishFallbackMessage surfaces invalid response and context drift clearly", () => {
  const hEn = makePromptHarness("en");
  expect(hEn.polishFallbackMessage("ai_invalid_response")).toContain("non-JSON");
  expect(hEn.polishFallbackMessage("ai_context_drift")).toContain("drifted");

  const hZh = makePromptHarness("zh-CN");
  expect(hZh.polishFallbackMessage("ai_invalid_response")).toContain("已保留原草稿");
  expect(hZh.polishFallbackMessage("ai_context_drift")).toContain("偏离");
});

test("prompt startPolish spawns an async task so notify succeeds after await", async () => {
  let textVal = "rough prompt";
  let resolveH2: ((v: any) => void) | null = null;
  const el = makeElementProxy();
  const theme = () => new Proxy({}, { get: () => "#111111" });
  const mod = new Function(
    "View",
    "div",
    "svg",
    "v_flex",
    "h_flex",
    "InputState",
    "Input",
    "TextareaState",
    "Textarea",
    "run",
    "h2",
    "props",
    "closeOverlay",
    "theme",
    "settings",
    "checking",
    "nextCommand",
    "keys",
    "appWindow",
    `${promptSource}; return { Prompt };`,
  )(
    class {},
    () => el,
    () => el,
    () => el,
    () => el,
    { new: () => ({ value: () => "", set_selected_range: () => {}, on: () => {}, focus: () => {} }) },
    { new: () => el },
    {
      new: () => ({
        value: () => textVal,
        set_value: (v: string) => { textVal = v; },
        set_auto_grow: () => {},
        on: () => {},
        focus: () => {},
      }),
    },
    { new: () => el },
    () => {},
    () => new Promise((r) => { resolveH2 = r; }),
    () => ({ mode: "polish", value: "rough prompt", terminal: "t1", overlay: "ov-prompt" }),
    () => {},
    theme,
    () => ({ language: "zh-CN" }),
    () => false,
    async () => new Promise(() => {}),
    () => [],
    () => ({ platform: "linux" }),
  );

  const view = new mod.Prompt();
  view.init({}, { focus_handle: () => ({}), timer: { after: () => {} }, spawn: () => {} });

  // Simulate gpui-kit's call-scoped event cx: valid only during the synchronous click handler,
  // while cx.spawn provides a task-scoped cx that remains valid across await.
  let callAlive = true;
  let taskNotifies = 0;
  let spawnedDone: Promise<any> | null = null;
  const clickCx = {
    notify() {
      if (!callAlive) throw new TypeError("cx is no longer valid");
    },
    spawn(fn: (taskCx: any) => any) {
      const taskCx = { notify: () => { taskNotifies += 1; } };
      spawnedDone = Promise.resolve(fn(taskCx));
    },
  };

  view.startPolish(clickCx);
  callAlive = false; // on_click returned; CallScope popped
  expect(view.polishing).toBe(true);
  expect(taskNotifies).toBe(1);

  resolveH2!({
    code: 0,
    stdout: JSON.stringify({ usedAi: true, polished: "Refined prompt", summary: "Clearer" }),
    stderr: "",
  });
  await spawnedDone;

  expect(textVal).toBe("Refined prompt");
  expect(view.polishing).toBe(false);
  expect(taskNotifies).toBe(2);
});

test("new-menu pairGuide filters unsupported CLIs, hides view toggles, and always launches terminal view", () => {
  const catalog = [
    { key: "claude", name: "Claude Code", installed: true, run: ["claude"] },
    { key: "cursor", name: "Cursor", installed: true, run: ["agent"] },
    { key: "codex", name: "Codex", installed: true, run: ["codex"] },
    { key: "copilot", name: "Copilot", installed: true, run: ["copilot"] },
  ];

  // 1. Terminal view in pairGuide hides cursor/copilot/terminal and re-indexes number keys on filtered list
  const guideCli = makeNewMenuHarness("terminal", { language: "zh-CN" }, { propsValue: { overlay: "ov-pg", pairGuide: true } });
  const m1 = new guideCli.NewMenu();
  m1.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  m1.agents = catalog;
  m1.gitRepo = false;
  const cliTree = m1.render({ notify() {} }).node;
  expect(findNode(cliTree, "nm-pair-guide")).toBeTruthy();
  expect(findNode(cliTree, "nm-view-terminal")).toBeNull();
  expect(findNode(cliTree, "nm-view-conversation")).toBeNull();
  expect(findNode(cliTree, "terminal")).toBeNull();
  expect(findNode(cliTree, "claude")).toBeTruthy();
  expect(findNode(cliTree, "codex")).toBeTruthy();
  expect(findNode(cliTree, "cursor")).toBeNull();
  expect(findNode(cliTree, "copilot")).toBeNull();
  cliTree.onKeyDown({ key: "2", modifiers: {} });
  expect(guideCli.runs).toEqual([
    { name: "tab.new", args: { name: "Codex", space: "sp1", argv: ["codex"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);

  // 2. Legacy saved conversation view in pairGuide is ignored: no chips, still filters to Pair-capable CLIs and launches terminal
  const guideConv = makeNewMenuHarness("conversation", { language: "en" }, { propsValue: { overlay: "ov-pg", pairGuide: true } });
  const m2 = new guideConv.NewMenu();
  m2.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  m2.agents = catalog;
  const convTree = m2.render({ notify() {} }).node;
  expect(findNode(convTree, "nm-view-terminal")).toBeNull();
  expect(findNode(convTree, "nm-view-conversation")).toBeNull();
  expect(findNode(convTree, "claude")).toBeTruthy();
  expect(findNode(convTree, "codex")).toBeTruthy();
  expect(findNode(convTree, "cursor")).toBeNull();
  expect(findNode(convTree, "copilot")).toBeNull();
  convTree.onKeyDown({ key: "1", modifiers: {} });
  expect(guideConv.runs).toEqual([
    { name: "tab.new", args: { name: "Claude Code", space: "sp1", argv: ["claude"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);

  // 3. Normal '+' menu (pairGuide omitted) remains untouched
  const normal = makeNewMenuHarness("terminal", { language: "en" }, {});
  const m3 = new normal.NewMenu();
  m3.init({}, { focus_handle: () => ({ focus() {} }), spawn() {} });
  m3.agents = catalog;
  const normTree = m3.render({ notify() {} }).node;
  expect(findNode(normTree, "nm-pair-guide")).toBeNull();
  expect(findNode(normTree, "nm-view-terminal")).toBeNull();
  expect(findNode(normTree, "nm-view-conversation")).toBeNull();
  expect(findNode(normTree, "terminal")).toBeTruthy();
  expect(findNode(normTree, "cursor")).toBeTruthy();
  normTree.onKeyDown({ key: "2", modifiers: {} });
  expect(normal.runs).toEqual([
    { name: "tab.new", args: { name: "Cursor", space: "sp1", argv: ["cursor-agent"], worktree: "off", view: "terminal", folder: "/repo/app" } },
  ]);
});

test("new-menu renders no view toggle chips and ignores legacy saved view values", () => {
  for (const legacy of ["processing", "conversation"]) {
    const h = makeNewMenuHarness(legacy, { language: "zh-CN" });
    const view = new h.NewMenu();
    view.agents = [{ key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true }];
    const tree = view.render({ notify() {} }).node;
    expect(findNode(tree, "nm-view-terminal")).toBeNull();
    expect(findNode(tree, "nm-view-conversation")).toBeNull();
    expect(findNode(tree, "nm-view-processing")).toBeNull();

    // Clicking an agent always dispatches terminal view regardless of the legacy saved value.
    findNode(tree, "claude").click({}, { stop_propagation() {}, notify() {} });
    expect(h.runs.at(-1)).toEqual({
      name: "tab.new",
      args: { name: "Claude Code", space: "sp1", argv: ["claude"], worktree: "off", view: "terminal", folder: "/repo/app" },
    });

    // Digit shortcut also always dispatches terminal view.
    const keyTree = view.render({ notify() {} }).node;
    keyTree.onKeyDown({ key: "1", modifiers: {} });
    expect(h.runs.at(-1).args.view).toBe("terminal");
    expect(h.sharedStore["new-menu.agent-view"]).toBe(legacy);
  }

  const en = makeNewMenuHarness("conversation", { language: "en" });
  const enView = new en.NewMenu();
  enView.agents = [];
  const enTree = enView.render({ notify() {} }).node;
  expect(findNode(enTree, "nm-view-terminal")).toBeNull();
  expect(findNode(enTree, "nm-view-conversation")).toBeNull();
});
