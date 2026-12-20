import { expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";

type MockNode = {
  kind: string;
  __id: string | null;
  __children: any[];
  onClick: ((e: any, cx: any) => void) | null;
  [k: string]: any;
};

function makeNode(kind: string): MockNode {
  const node: MockNode = { kind, __id: null, __children: [], onClick: null };
  const proxy: any = new Proxy(node, {
    get(target, prop) {
      if (prop === "id") return (v: string) => { target.__id = v; return proxy; };
      if (prop === "child") return (c: any) => { if (c !== null && c !== undefined) target.__children.push(c); return proxy; };
      if (prop === "children") return (arr: any[]) => { for (const c of arr ?? []) if (c !== null && c !== undefined) target.__children.push(c); return proxy; };
      if (prop === "when") return (cond: boolean, fn: (el: any) => any) => (cond ? fn(proxy) : proxy);
      if (prop === "on_click") return (fn: (e: any, cx: any) => void) => { target.onClick = fn; return proxy; };
      if (prop in target) return target[prop as keyof MockNode];
      return () => proxy;
    },
  });
  return proxy;
}

function findById(node: any, id: string): MockNode | null {
  if (!node || typeof node !== "object") return null;
  if (node.__id === id) return node;
  for (const child of node.__children ?? []) {
    const found = findById(child, id);
    if (found) return found;
  }
  return null;
}

function collectText(node: any): string {
  if (node === null || node === undefined) return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (typeof node !== "object") return "";
  return (node.__children ?? []).map(collectText).join(" ");
}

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
const uiImports: Record<string, any> = {
  View: class {},
  div: () => makeNode("div"),
  svg: () => makeNode("svg"),
  image: () => makeNode("image"),
  v_flex: () => makeNode("v_flex"),
  h_flex: () => makeNode("h_flex"),
  Input: { new: () => makeNode("Input") },
  Popup: { new: (_id: string, trigger: any) => makeNode("Popup").child(trigger) },
  home: () => "/home/tester",
  appHome: () => "/home/tester/.config/herdr2-app",
  notify: () => {},
  readTextFile: async () => null,
  writeTextFile: async () => {},
  hc: async () => ({ code: 0, stdout: "{}", stderr: "" }),
  checking: () => false,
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
  hover: "#333",
};

function makeView(Settings: any, opts: { lang?: string; url?: string; key?: string; status?: any } = {}) {
  const view = new Settings();
  view.person = { language: opts.lang ?? "en" };
  view.machineList = [];
  view.aiStatus = opts.status === undefined ? { baseUrl: "https://api.example.com/v1", enabled: true, configured: true, availableModels: [] } : opts.status;
  view.aiLoading = false;
  view.aiSaving = false;
  view.aiTesting = false;
  view.aiModelsLoading = false;
  view.aiModelsResult = null;
  view.aiTestResult = null;
  view.aiError = null;
  view.aiProbingPromptMode = false;
  view.aiPromptProbeResult = null;
  view.droveMachine = "remote-box";
  view.droveKeyDirty = false;
  let urlVal = opts.url ?? "";
  let keyVal = opts.key ?? "";
  view.droveUrlInput = { value: () => urlVal, set_value: (v: string) => { urlVal = v; } };
  view.droveKeyInput = { value: () => keyVal, set_value: (v: string) => { keyVal = v; } };
  view.setUrl = (v: string) => { urlVal = v; };
  view.setKey = (v: string) => { keyVal = v; };
  return view;
}

test("ai_view renders Fetch Models button in both locales and loading state", () => {
  const Settings = makeSettings();
  const cx = { notify() {}, spawn() {} };

  const enView = makeView(Settings, { lang: "en" });
  const enBtn = findById(enView.ai(theme, cx), "st-ai-fetch-models");
  expect(enBtn).toBeTruthy();
  expect(collectText(enBtn)).toContain("Fetch Models");
  expect(typeof enBtn?.onClick).toBe("function");

  enView.machineList = [{ name: "ubuntu", temporary: false }];
  const enAiText = collectText(enView.ai(theme, cx));
  expect(enAiText).toContain("Saved locally on this machine — independent from remote SSH machines");
  expect(enAiText).not.toContain("Shared across");

  enView.aiModelsLoading = true;
  expect(collectText(findById(enView.ai(theme, cx), "st-ai-fetch-models"))).toContain("Fetching…");

  const zhView = makeView(Settings, { lang: "zh-CN" });
  zhView.machineList = [{ name: "ubuntu", temporary: false }];
  const zhAiText = collectText(zhView.ai(theme, cx));
  expect(zhAiText).toContain("仅保存在本机，与 SSH 远程主机相互独立");
  expect(zhAiText).not.toContain("自动同步");
  expect(collectText(findById(zhView.ai(theme, cx), "st-ai-fetch-models"))).toContain("获取模型列表");

  zhView.aiModelsLoading = true;
  expect(collectText(findById(zhView.ai(theme, cx), "st-ai-fetch-models"))).toContain("获取中…");
});

test("ai_view renders fetch status feedback and updates protocol badge from aiModelsResult", () => {
  const Settings = makeSettings();
  const cx = { notify() {}, spawn() {} };
  const view = makeView(Settings, { lang: "zh-CN" });

  view.aiModelsResult = {
    ok: true,
    protocol: "anthropic",
    models: ["claude-sonnet-4-6", "claude-opus-4-6"],
    latencyMs: 88,
  };
  let tree = view.ai(theme, cx);
  expect(collectText(findById(tree, "st-ai-models-status"))).toContain("2 个模型");
  expect(collectText(findById(tree, "st-ai-models-status"))).toContain("88ms");
  expect(collectText(findById(tree, "st-ai-models-status"))).toContain("Claude");
  expect(collectText(findById(tree, "st-ai-protocol-badge"))).toContain("Claude");

  view.aiModelsResult = { ok: true, models: [], latencyMs: 42 };
  tree = view.ai(theme, cx);
  expect(collectText(findById(tree, "st-ai-models-status"))).toContain("未返回可用模型");

  view.aiModelsResult = { ok: false, models: [], error: "Unauthorized (401)" };
  tree = view.ai(theme, cx);
  expect(collectText(findById(tree, "st-ai-models-status"))).toContain("Unauthorized (401)");
});

test("fetchAiModels sends ai models payload, guards concurrent calls, and populates models immediately", async () => {
  const calls: string[][] = [];
  const written: Record<string, string> = {};
  let resolveFetch!: (v: any) => void;
  const Settings = makeSettings({
    writeTextFile: async (path: string, text: string) => {
      written[path] = text;
    },
    hc: async (args: string[]) => {
      calls.push(args);
      return await new Promise((resolve) => {
        resolveFetch = resolve;
      });
    },
  });

  const view = makeView(Settings, { url: "  https://relay.example.com/v1  ", key: "  sk-temp  " });
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn(fn: (c: any) => Promise<void>) { pending.push(fn(cx)); } };

  view.fetchAiModels(cx);
  // Second click while in-flight must be ignored.
  view.fetchAiModels(cx);
  expect(view.aiModelsLoading).toBe(true);
  expect(pending.length).toBe(1);

  await Promise.resolve();
  resolveFetch({
    code: 0,
    stdout: JSON.stringify({
      ok: true,
      baseUrl: "https://relay.example.com/v1",
      protocol: "anthropic",
      models: ["claude-sonnet-4-6", " claude-opus-4-6 ", "claude-sonnet-4-6", ""],
      latencyMs: 120,
    }),
    stderr: "",
  });
  await Promise.all(pending.splice(0));

  expect(view.aiModelsLoading).toBe(false);
  expect(calls.length).toBe(1);
  expect(calls[0].slice(0, 3)).toEqual(["ai", "models", "--file"]);
  expect(calls[0]).toContain("--consume");
  expect(calls[0]).not.toContain("--on");

  const reqFile = calls[0][3];
  expect(JSON.parse(written[reqFile])).toEqual({
    baseUrl: "https://relay.example.com/v1",
    apiKey: "sk-temp",
  });
  expect(view.aiStatus.availableModels).toEqual(["claude-sonnet-4-6", "claude-opus-4-6"]);
  expect(view.aiStatus.protocol).toBe("anthropic");
  expect(view.aiAvailableModels()).toEqual(["claude-sonnet-4-6", "claude-opus-4-6"]);
});

test("fetchAiModels omits blank apiKey, falls back to saved URL, and handles null aiStatus", async () => {
  const calls: string[][] = [];
  const written: Record<string, string> = {};
  const Settings = makeSettings({
    writeTextFile: async (path: string, text: string) => {
      written[path] = text;
    },
    hc: async (args: string[]) => {
      calls.push(args);
      return {
        code: 0,
        stdout: JSON.stringify({ ok: true, baseUrl: "https://saved.example.com/v1", models: ["gpt-5-mini"], latencyMs: 35 }),
        stderr: "",
      };
    },
  });

  const view = makeView(Settings, { url: "  ", key: "   ", status: { baseUrl: "https://saved.example.com/v1", availableModels: [] } });
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn(fn: (c: any) => Promise<void>) { pending.push(fn(cx)); } };
  view.fetchAiModels(cx);
  await Promise.all(pending.splice(0));

  expect(JSON.parse(written[calls[0][3]])).toEqual({});
  expect(view.aiAvailableModels()).toEqual(["gpt-5-mini"]);

  // Also works when aiStatus is null before initial load.
  const nullStatusView = makeView(Settings, { url: "https://new.example.com/v1", key: "", status: null });
  nullStatusView.fetchAiModels(cx);
  await Promise.all(pending.splice(0));
  expect(nullStatusView.aiAvailableModels()).toEqual(["gpt-5-mini"]);
});

test("fetchAiModels rejects empty URL locally and surfaces failure responses", async () => {
  const calls: string[][] = [];
  const Settings = makeSettings({
    hc: async (args: string[]) => {
      calls.push(args);
      return { code: 1, stdout: JSON.stringify({ error: { message: "boom" } }), stderr: "" };
    },
  });

  const view = makeView(Settings, { lang: "zh-CN", url: "", status: { baseUrl: "", availableModels: [] } });
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn(fn: (c: any) => Promise<void>) { pending.push(fn(cx)); } };

  view.fetchAiModels(cx);
  expect(calls.length).toBe(0);
  expect(view.aiModelsLoading).toBe(false);
  expect(view.aiModelsResult).toEqual({
    ok: false,
    models: [],
    error: "请先填写远端服务地址",
  });

  view.setUrl("https://broken.example.com/v1");
  view.fetchAiModels(cx);
  await Promise.all(pending.splice(0));
  expect(calls.length).toBe(1);
  expect(view.aiModelsLoading).toBe(false);
  expect(view.aiModelsResult?.ok).toBe(false);
  expect(view.aiModelsResult?.error).toBe("boom");
});

test("fetchAiModels clears stale result when endpoint or key changes via saveAiPatch or loadAi", async () => {
  const Settings = makeSettings({
    hc: async (args: string[]) => {
      if (args[1] === "status") {
        return { code: 0, stdout: JSON.stringify({ baseUrl: "https://api.example.com/v1", availableModels: ["m1"] }), stderr: "" };
      }
      return { code: 0, stdout: JSON.stringify({ baseUrl: "https://next.example.com/v1", availableModels: [] }), stderr: "" };
    },
  });
  const view = makeView(Settings);
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn(fn: (c: any) => Promise<void>) { pending.push(fn(cx)); } };

  // Unrelated patch keeps aiModelsResult intact.
  view.aiModelsResult = { ok: true, models: ["m1"], latencyMs: 12 };
  view.saveAiPatch({ effort: "high" }, cx);
  await Promise.all(pending.splice(0));
  expect(view.aiModelsResult).toEqual({ ok: true, models: ["m1"], latencyMs: 12 });

  // Changing baseUrl, apiKey, or clearKey clears aiModelsResult.
  for (const patch of [{ baseUrl: "https://next.example.com/v1" }, { apiKey: "sk-new" }, { clearKey: true }]) {
    view.aiModelsResult = { ok: true, models: ["m1"], latencyMs: 12 };
    view.saveAiPatch(patch, cx);
    await Promise.all(pending.splice(0));
    expect(view.aiModelsResult).toBeNull();
  }

  // Refreshing from Core via loadAi also clears stale unsaved fetch results.
  view.aiModelsResult = { ok: true, models: ["unsaved-model"], latencyMs: 15 };
  await view.loadAi();
  expect(view.aiModelsResult).toBeNull();
});
