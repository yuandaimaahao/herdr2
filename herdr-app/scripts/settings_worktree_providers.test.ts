import { expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";
import { element, findById, textOf } from "./test_harness.ts";

async function loadBundledSettingsSource(): Promise<string> {
  const settingsRoot = new URL("../defaults/frame/settings/", import.meta.url);
  const catalogSrc = await readFile(new URL("catalog.js", settingsRoot), "utf8");
  const sectionNames = (await readdir(new URL("sections/", settingsRoot)))
    .filter((f) => f.endsWith(".js"))
    .sort();
  const sectionSrcs = await Promise.all(
    sectionNames.map((f) => readFile(new URL(`sections/${f}`, settingsRoot), "utf8")),
  );
  const mainSrc = await readFile(new URL("main.js", settingsRoot), "utf8");
  const cleanPart = (txt: string) =>
    txt
      .replace(/^import\s+[^;]*?from\s+["'](?:\.\.?\/catalog\.js|\.\/sections\/[^"']+)["'];?\s*\n?/gm, "")
      .replace(/from\s+["']\.\.\/shortcuts_model\.js["']/g, 'from "./shortcuts_model.js"')
      .replace(/^export\s+(const|function)\s+/gm, "$1 ");
  return [cleanPart(catalogSrc), ...sectionSrcs.map(cleanPart), cleanPart(mainSrc)].join("\n\n");
}

const source = await loadBundledSettingsSource();

const calls: string[][] = [];
let h2Handler: (args: string[]) => Promise<any> = async () => ({ code: 0, stdout: "{}", stderr: "" });
let pickHandler: (opts: any) => Promise<string | null> = async () => null;
const pickerCalls: any[] = [];

const uiImports: Record<string, any> = {
  View: class {},
  div: element,
  svg: element,
  image: element,
  v_flex: element,
  h_flex: element,
  Input: { new: element },
  Popup: { new: (_id: any, trigger: any) => trigger },
  InputState: { new: () => ({ on() {}, focus() {}, value: () => "", set_value() {} }) },
  Scrollbar: { vertical: () => element() },
  ScrollHandle: { new: () => ({}) },
  TextareaState: { new: () => ({ on() {}, set_value() {}, value: () => "" }) },
  theme: () => ({}),
  themes: () => [],
  layouts: () => [],
  keys: () => [],
  settings: () => ({}),
  checking: () => false,
  h2: async (args: string[]) => {
    calls.push(args);
    return await h2Handler(args);
  },
  hc: async (args: string[]) => {
    calls.push(args);
    return await h2Handler(args);
  },
  pickFolder: async (opts: any) => {
    pickerCalls.push(opts);
    return await pickHandler(opts);
  },
  spaces: () => [],
  props: () => ({}),
  notify: () => {},
  readTextFile: async () => null,
  writeTextFile: async () => {},
};

function makeSettings(overrides: Record<string, any> = {}) {
  const merged = { ...uiImports, ...overrides };
  const names = [...new Set(
    [...source.matchAll(/^import\s*\{([\s\S]*?)\}\s*from\s*["'][^"']+["'];?/gm)]
      .flatMap((m) => m[1].split(",").map((n) => n.trim()).filter(Boolean)),
  )];
  const args = names.map((name) => merged[name] ?? (() => undefined));
  return new Function(
    ...names,
    source
      .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
      .replace("export default class Settings", "class Settings") + "\nreturn Settings;",
  )(...args);
}

const theme = {
  background: "#111",
  surface: "#222",
  raised: "#333",
  border: "#444",
  foreground: "#fff",
  muted: "#aaa",
  dim: "#666",
  accent: "#09f",
  accent_foreground: "#000",
  ansi2: "#0a0",
  blocked: "#f33",
  working: "#fa0",
  hover: "#333",
};

function makeView(Settings: any, opts: { lang?: string; machine?: string | null; input?: string } = {}) {
  const view = new Settings();
  view.person = { language: opts.lang ?? "en" };
  view.machineList = [
    { name: "devbox", temporary: false },
    { name: "temp-box", temporary: true },
  ];
  view.providerMachine = opts.machine ?? null;
  view.providerData = null;
  view.providerLoading = false;
  view.providerBusy = null;
  view.providerBrowsing = false;
  view.providerError = null;
  view.providerNotice = null;
  let value = opts.input ?? "";
  view.providerPathInput = {
    value: () => value,
    set_value: (v: string) => { value = v; },
  };
  view.currentInput = () => value;
  return view;
}

function syncCx() {
  let task: Promise<unknown> | null = null;
  const cx = {
    notified: 0,
    notify() { this.notified++; },
    stop_propagation() {},
    spawn(fn: (cx: any) => Promise<unknown>) {
      task = fn(cx);
      return task;
    },
  };
  return { cx, done: () => task ?? Promise.resolve() };
}

const listPayload = {
  configPath: "/home/dev/.config/herdr2/workspace-providers.json",
  providers: ["/repo", "/old"],
  entries: [
    { path: "/repo", exists: true, hasHook: true, canonicalPath: "/repo", isCanonical: true },
    { path: "/old", exists: false, hasHook: false, canonicalPath: "/real/old", isCanonical: false },
  ],
};

test("providerArgs appends --on only for a remote machine", () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  expect(view.providerArgs(["worktree", "providers", "list"])).toEqual(["worktree", "providers", "list"]);
  view.providerMachine = "devbox";
  expect(view.providerArgs(["worktree", "providers", "list"])).toEqual(["worktree", "providers", "list", "--on", "devbox"]);
});

test("loadWorktreeProviders lists local and remote allowlists and surfaces Core errors", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  calls.length = 0;
  try {
    h2Handler = async (args) => {
      if (args.includes("devbox")) {
        return { code: 0, stdout: JSON.stringify({ ...listPayload, configPath: "/remote/workspace-providers.json" }), stderr: "" };
      }
      if (args.includes("broken")) {
        return { code: 1, stdout: JSON.stringify({ error: { message: "workspace-providers.json is malformed JSON at line 1" } }), stderr: "" };
      }
      return { code: 0, stdout: JSON.stringify(listPayload), stderr: "" };
    };
    await view.loadWorktreeProviders();
    expect(calls[0]).toEqual(["worktree", "providers", "list", "--json"]);
    expect(view.providerData?.configPath).toBe(listPayload.configPath);
    expect(view.providerData?.entries).toHaveLength(2);
    expect(view.providerError).toBeNull();
    expect(view.providerLoading).toBe(false);

    view.providerMachine = "devbox";
    view.providerError = null;
    await view.loadWorktreeProviders();
    expect(calls[1]).toEqual(["worktree", "providers", "list", "--on", "devbox", "--json"]);
    expect(view.providerData?.configPath).toBe("/remote/workspace-providers.json");

    view.providerMachine = "broken";
    view.providerError = null;
    await view.loadWorktreeProviders();
    expect(calls[2]).toEqual(["worktree", "providers", "list", "--on", "broken", "--json"]);
    expect(view.providerError).toBe("workspace-providers.json is malformed JSON at line 1");
    expect(view.providerLoading).toBe(false);
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("malformed Core stdout is reported instead of treated as an allowlist", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  try {
    h2Handler = async () => ({ code: 0, stdout: "not-json", stderr: "" });
    await view.loadWorktreeProviders();
    expect(view.providerError).toContain("Malformed JSON from Core");
    expect(view.providerData).toBeNull();

    h2Handler = async () => ({ code: 0, stdout: "", stderr: "" });
    await view.loadWorktreeProviders();
    expect(view.providerError).toContain("Malformed JSON from Core");
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("addWorktreeProvider forwards path and --on, updates entries and clears input", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings, { input: " /new/owner " });
  const added = {
    configPath: "/home/dev/.config/herdr2/workspace-providers.json",
    addedPath: "/new/owner",
    alreadyPresent: false,
    hasHook: true,
    providers: ["/repo", "/new/owner"],
    entries: [{ path: "/new/owner", exists: true, hasHook: true, canonicalPath: "/new/owner", isCanonical: true }],
  };
  calls.length = 0;
  try {
    h2Handler = async () => ({ code: 0, stdout: JSON.stringify(added), stderr: "" });
    const { cx, done } = syncCx();
    view.addWorktreeProvider(cx);
    await done();
    expect(calls[0]).toEqual(["worktree", "providers", "add", "/new/owner", "--json"]);
    expect(view.providerData?.entries).toEqual(added.entries);
    expect(view.providerData?.configPath).toBe(added.configPath);
    expect(view.providerNotice).toContain("/new/owner");
    expect(view.providerNotice).toContain("Added to allowlist");
    expect(view.currentInput()).toBe("");
    expect(view.providerBusy).toBeNull();

    view.providerMachine = "devbox";
    view.providerPathInput.set_value("/remote/owner");
    view.addWorktreeProvider(cx);
    await done();
    expect(calls[1]).toEqual(["worktree", "providers", "add", "/remote/owner", "--on", "devbox", "--json"]);
    expect(view.providerNotice).toContain("(devbox)");
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("addWorktreeProvider rejects empty input and keeps Core errors inline", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings, { input: "   " });
  const { cx, done } = syncCx();
  calls.length = 0;
  view.addWorktreeProvider(cx);
  expect(calls).toEqual([]);
  expect(view.providerError).toContain("Please enter");

  view.providerPathInput.set_value("/bad");
  view.providerError = null;
  try {
    h2Handler = async () => ({ code: 1, stdout: JSON.stringify({ error: { message: "Owner directory does not exist: /bad" } }), stderr: "" });
    const run = syncCx();
    view.addWorktreeProvider(run.cx);
    await run.done();
    expect(view.providerError).toBe("Owner directory does not exist: /bad");
    expect(view.providerData).toBeNull();
    expect(view.providerBusy).toBeNull();
    await done();
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("removeWorktreeProvider removes entries locally and with --on", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  view.providerData = {
    configPath: listPayload.configPath,
    providers: ["/repo", "/old"],
    entries: listPayload.entries,
  };
  const removed = {
    configPath: listPayload.configPath,
    removedPath: "/repo",
    removed: true,
    providers: ["/old"],
    entries: [listPayload.entries[1]],
  };
  calls.length = 0;
  try {
    h2Handler = async () => ({ code: 0, stdout: JSON.stringify(removed), stderr: "" });
    const { cx, done } = syncCx();
    view.removeWorktreeProvider("/repo", cx);
    await done();
    expect(calls[0]).toEqual(["worktree", "providers", "remove", "/repo", "--json"]);
    expect(view.providerData?.entries).toEqual(removed.entries);
    expect(view.providerNotice).toContain("Removed from allowlist: /repo");
    expect(view.providerBusy).toBeNull();

    view.providerMachine = "devbox";
    view.removeWorktreeProvider("/old", cx);
    await done();
    expect(calls[1]).toEqual(["worktree", "providers", "remove", "/old", "--on", "devbox", "--json"]);
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("browseWorktreeProvider uses pickFolder locally and refuses on remote machines", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  pickerCalls.length = 0;
  try {
    pickHandler = async () => "/picked/owner";
    const local = syncCx();
    view.browseWorktreeProvider(local.cx);
    await local.done();
    expect(pickerCalls).toHaveLength(1);
    expect(view.currentInput()).toBe("/picked/owner");
    expect(view.providerError).toBeNull();

    pickHandler = async () => null;
    view.providerPathInput.set_value("/keep");
    const cancel = syncCx();
    view.browseWorktreeProvider(cancel.cx);
    await cancel.done();
    expect(view.currentInput()).toBe("/keep");

    view.providerMachine = "devbox";
    view.providerPathInput.set_value("/manual");
    const remote = syncCx();
    view.browseWorktreeProvider(remote.cx);
    await remote.done();
    expect(pickerCalls).toHaveLength(2);
    expect(view.currentInput()).toBe("/manual");
    expect(view.providerError).toContain("devbox");
    expect(view.providerError).toContain("manually");
  } finally {
    pickHandler = async () => null;
  }
});

test("selectProviderMachine clears data and reloads the selected Core", async () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  view.providerData = { configPath: "/local", providers: [], entries: [] };
  calls.length = 0;
  try {
    h2Handler = async (args) => ({
      code: 0,
      stdout: JSON.stringify({ ...listPayload, configPath: args.includes("devbox") ? "/remote" : "/local" }),
      stderr: "",
    });
    const { cx, done } = syncCx();
    view.selectProviderMachine("devbox", cx);
    await done();
    expect(view.providerMachine).toBe("devbox");
    expect(calls[0]).toEqual(["worktree", "providers", "list", "--on", "devbox", "--json"]);
    expect(view.providerData?.configPath).toBe("/remote");
  } finally {
    h2Handler = async () => ({ code: 0, stdout: "{}", stderr: "" });
  }
});

test("worktreeProviders renders entries with badges, config path, and actions", () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  const cx = { notify() {}, spawn() {}, stop_propagation() {} };
  view.providerData = {
    configPath: listPayload.configPath,
    providers: listPayload.providers,
    entries: listPayload.entries,
  };
  const tree = view.worktreeProviders(theme, cx).node;
  const text = textOf(tree);
  expect(text).toContain(listPayload.configPath);
  expect(text).toContain("/repo");
  expect(text).toContain("/old");
  expect(text).toContain("/real/old");
  expect(text).toContain("Exists");
  expect(text).toContain("Hook found");
  expect(text).toContain("Missing");
  expect(text).toContain("No hook");
  expect(text).toContain("Non-canonical");
  expect(findById(tree, "st-wp-add")).not.toBeNull();
  expect(findById(tree, "st-wp-browse")).not.toBeNull();
  expect(findById(tree, "st-wp-remove-0")).not.toBeNull();
  expect(findById(tree, "st-wp-remove-1")).not.toBeNull();
  // Temporary machines stay out of the selector.
  expect(findById(tree, "st-wp-m-devbox")).not.toBeNull();
  expect(findById(tree, "st-wp-m-temp-box")).toBeNull();

  // Remote selection hides Browse and shows the local-only hint.
  view.providerMachine = "devbox";
  view.person = { language: "zh-CN" };
  const remoteTree = view.worktreeProviders(theme, cx).node;
  expect(findById(remoteTree, "st-wp-browse")).toBeNull();
  expect(findById(remoteTree, "st-wp-browse-hint")).not.toBeNull();
  const remoteText = textOf(remoteTree);
  expect(remoteText).toContain("目录存在");
  expect(remoteText).toContain("非规范路径");
  expect(remoteText).toContain("移除");
});

test("worktreeProviders renders empty, loading, and inline error/notice states", () => {
  const Settings = makeSettings();
  const view = makeView(Settings);
  const cx = { notify() {}, spawn() {}, stop_propagation() {} };

  view.providerData = { configPath: listPayload.configPath, providers: [], entries: [] };
  const emptyTree = view.worktreeProviders(theme, cx).node;
  expect(findById(emptyTree, "st-wp-empty")).not.toBeNull();
  expect(textOf(emptyTree)).toContain("No workspace providers authorized yet");

  view.providerData = null;
  view.providerLoading = true;
  const loadingTree = view.worktreeProviders(theme, cx).node;
  expect(findById(loadingTree, "st-wp-loading")).not.toBeNull();

  view.providerLoading = false;
  view.providerError = "workspace-providers.json is malformed JSON";
  view.providerNotice = "Removed from allowlist: /old";
  const feedbackTree = view.worktreeProviders(theme, cx).node;
  expect(textOf(findById(feedbackTree, "st-wp-error"))).toContain("malformed JSON");
  expect(textOf(findById(feedbackTree, "st-wp-notice"))).toContain("Removed from allowlist");
});

test("Worktrees section is registered in the Settings catalog and wired into init/render", async () => {
  const catalog = await readFile(new URL("../defaults/frame/settings/catalog.js", import.meta.url), "utf8");
  expect(catalog).toContain('id: "worktrees"');
  expect(source).toContain("worktreeProvidersMethods");
  expect(source).toContain('activeSection === "worktrees"');
  const Settings = makeSettings();
  const view = makeView(Settings);
  expect(view.isSectionVisible("worktrees")).toBe(true);
});
