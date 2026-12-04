import { expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";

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

test("Settings gives AI Assistant and Agents & ACP independent scroll containers and ScrollHandles", async () => {
  const source = await loadBundledSettingsSource();
  const names = [...new Set(
    [...source.matchAll(/^import\s*\{([\s\S]*?)\}\s*from\s*["'][^"']+["'];?/gm)]
      .flatMap((m) => m[1].split(",").map((n) => n.trim()).filter(Boolean)),
  )];

  const createdHandles: Array<{ id: number }> = [];
  const makeNode = (kind: string, init: Record<string, any> = {}) => {
    const node: any = {
      kind,
      nodeId: null,
      trackScroll: null,
      scrollbarId: null,
      overflowYScroll: false,
      nodeChildren: [],
      ...init,
    };
    const api: any = new Proxy(node, {
      get(target, prop) {
        if (prop === "id") return (v: string) => { target.nodeId = v; return api; };
        if (prop === "track_scroll") return (h: any) => { target.trackScroll = h; return api; };
        if (prop === "overflow_y_scroll") return () => { target.overflowYScroll = true; return api; };
        if (prop === "child") return (c: any) => { if (c != null) target.nodeChildren.push(c); return api; };
        if (prop === "children") return (list: any[]) => { for (const c of list ?? []) if (c != null) target.nodeChildren.push(c); return api; };
        if (prop === "when") return (cond: boolean, fn: (el: any) => any) => (cond ? fn(api) : api);
        if (prop in target) return target[prop];
        return () => api;
      },
    });
    return api;
  };
  const findAll = (root: any, pred: (n: any) => boolean, out: any[] = []): any[] => {
    if (!root || typeof root !== "object") return out;
    if (pred(root)) out.push(root);
    for (const c of root.nodeChildren ?? []) findAll(c, pred, out);
    return out;
  };

  const mockValues: Record<string, any> = {
    View: class {},
    div: () => makeNode("div"),
    svg: () => makeNode("svg"),
    v_flex: () => makeNode("v_flex"),
    h_flex: () => makeNode("h_flex"),
    Scrollbar: { vertical: (id: string) => makeNode("scrollbar", { scrollbarId: id }) },
    ScrollHandle: { new: () => { const h = { id: createdHandles.length + 1 }; createdHandles.push(h); return h; } },
    InputState: { new: () => ({ on() {}, set_value() {}, set_masked() {}, value: () => "" }) },
    TextareaState: { new: () => ({ on() {}, set_auto_grow() {}, set_value() {}, value: () => "" }) },
    theme: () => ({
      background: "#111", surface: "#222", raised: "#333", border: "#444",
      foreground: "#fff", muted: "#aaa", dim: "#666", accent: "#09f",
      accent_foreground: "#000", working: "#fa0", blocked: "#f33", hover: "#333",
    }),
    settings: () => ({ language: "zh-CN" }),
    props: () => ({ section: "ai" }),
    shared: () => undefined,
    checking: () => true,
    spaces: () => [],
  };
  const args = names.map((name) => mockValues[name] ?? (() => undefined));
  const Settings = new Function(
    ...names,
    source
      .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
      .replace("export default class Settings", "class Settings") + "\nreturn Settings;",
  )(...args);

  const view = new Settings();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    spawn() {},
    timer: { every() {} },
    notify() {},
  };
  view.init({}, cx);
  view.ai = () => makeNode("ai-body");
  view.agents = () => makeNode("agents-body");

  expect(view.sectionScrollHandles.ai).toBeTruthy();
  expect(view.sectionScrollHandles.agents).toBeTruthy();
  expect(view.sectionScrollHandles.ai).not.toBe(view.sectionScrollHandles.agents);

  view.section = "ai";
  const aiTree = view.render(cx);
  const aiScrollers = findAll(aiTree, (n) => n.overflowYScroll);
  const aiBars = findAll(aiTree, (n) => n.kind === "scrollbar");
  expect(aiScrollers).toHaveLength(1);
  expect(aiScrollers[0].nodeId).toBe("st-body-ai");
  expect(aiScrollers[0].trackScroll).toBe(view.sectionScrollHandles.ai);
  expect(aiBars).toHaveLength(1);
  expect(aiBars[0].scrollbarId).toBe("st-body-ai");

  view.section = "agents";
  const agentsTree = view.render(cx);
  const agentsScrollers = findAll(agentsTree, (n) => n.overflowYScroll);
  const agentsBars = findAll(agentsTree, (n) => n.kind === "scrollbar");
  expect(agentsScrollers).toHaveLength(1);
  expect(agentsScrollers[0].nodeId).toBe("st-body-agents");
  expect(agentsScrollers[0].trackScroll).toBe(view.sectionScrollHandles.agents);
  expect(agentsBars).toHaveLength(1);
  expect(agentsBars[0].scrollbarId).toBe("st-body-agents");
});
