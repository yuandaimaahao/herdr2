import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";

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
        if (method === "on_click") node.click = args[0];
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

function makeNewMenuHarness(mode = "acp", settingsValue: any = { language: "en" }) {
  const runs: { name: string; args?: any }[] = [];
  const closed: any[] = [];
  const sharedStore: Record<string, any> = { "new-menu.agent-mode": mode };
  const theme = () => new Proxy({}, { get: () => "#111111" });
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
    () => [{ id: "sp1", active: true, folder: "/repo/app", tabs: [] }],
    () => [],
    async () => [],
    (name: string, args?: any) => runs.push({ name, args }),
    async () => ({ code: 0, stdout: "{}", stderr: "" }),
    () => {},
    (id: any) => closed.push(id),
    () => ({ overlay: "ov-1" }),
    () => ({ platform: "linux" }),
    () => [],
    (k: string) => sharedStore[k],
    (k: string, v: any) => { sharedStore[k] = v; },
    () => settingsValue,
  );
  return { NewMenu, runs, closed, sharedStore, inputStates };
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

test("new-menu supports built-in TRAE CLI in both ACP and CLI modes", () => {
  const h = makeNewMenuHarness("acp");
  const view = new h.NewMenu();
  const trae = { key: "trae", name: "TRAE CLI", icon: "icons/trae.svg", tint: true, run: ["traex"], installed: true };

  view.launchAgent(trae, { id: "sp1", folder: "/repo/app", tabs: [] }, true);
  view.launchAgent(trae, { id: "sp1", folder: "/repo/app", tabs: [] }, false);

  expect(h.runs).toEqual([
    { name: "tab.new", args: { space: "sp1", acp: true, agent: "trae", worktree: "off", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "TRAE CLI", space: "sp1", argv: ["traex"], worktree: "off", folder: "/repo/app" } },
  ]);
});

test("new-menu supports built-in Qoder CN in both ACP and CLI modes", () => {
  const h = makeNewMenuHarness("acp");
  const view = new h.NewMenu();
  const qodercn = {
    key: "qodercn",
    name: "Qoder CN",
    icon: "icons/qoder.svg",
    tint: true,
    run: ["qoderclicn", "--dangerously-skip-permissions"],
    installed: true,
  };

  view.launchAgent(qodercn, { id: "sp1", folder: "/repo/app", tabs: [] }, true);
  view.launchAgent(qodercn, { id: "sp1", folder: "/repo/app", tabs: [] }, false);

  expect(h.runs).toEqual([
    { name: "tab.new", args: { space: "sp1", acp: true, agent: "qodercn", worktree: "off", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "Qoder CN", space: "sp1", argv: ["qoderclicn", "--dangerously-skip-permissions"], worktree: "off", folder: "/repo/app" } },
  ]);
});

test("new-menu supports built-in CodeBuddy in both ACP and CLI modes", () => {
  const h = makeNewMenuHarness("acp");
  const view = new h.NewMenu();
  const codebuddy = {
    key: "codebuddy",
    name: "CodeBuddy",
    icon: "icons/codebuddy.svg",
    tint: true,
    run: ["codebuddy", "--dangerously-skip-permissions"],
    installed: true,
  };

  view.launchAgent(codebuddy, { id: "sp1", folder: "/repo/app", tabs: [] }, true);
  view.launchAgent(codebuddy, { id: "sp1", folder: "/repo/app", tabs: [] }, false);

  expect(h.runs).toEqual([
    { name: "tab.new", args: { space: "sp1", acp: true, agent: "codebuddy", worktree: "off", folder: "/repo/app" } },
    { name: "tab.new", args: { name: "CodeBuddy", space: "sp1", argv: ["codebuddy", "--dangerously-skip-permissions"], worktree: "off", folder: "/repo/app" } },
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

test("new-menu launches agents from the space origin folder and leaves plain terminals unchanged", () => {
  const h = makeNewMenuHarness("acp");
  const view = new h.NewMenu();
  view.agents = [];
  const agent = { key: "claude", name: "Claude Code", icon: "icons/claude.svg", tint: true, run: ["claude"], installed: true };
  const space = { id: "sp1", folder: "/repo/app", tabs: [{ id: "tb1" }] };
  view.launchAgent(agent, space, true);
  expect(h.runs.at(-1)).toEqual({
    name: "tab.new",
    args: { space: "sp1", acp: true, agent: "claude", worktree: "off", folder: "/repo/app" },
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
