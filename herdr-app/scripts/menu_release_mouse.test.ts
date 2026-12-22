import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";

// Exercise the shipped terminal menu's items with a stuck-tracking terminal:
// the "Release mouse tracking" item shows only while mouseTracking is true.
const source = await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8");
const element = () => {
  const node: any = { id: "", children: [], calls: {} as Record<string, any[]> };
  const el: any = new Proxy(node, {
    get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        node.calls[method] = args;
        if (method === "id") node.id = args[0];
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        if (method === "children") node.children.push(...args[0].map((c: any) => c?.node ?? c));
        if (method === "when" && args[0]) args[1](el);
        return el;
      };
    },
  });
  return el;
};

const values = {
  View: class {},
  div: element,
  svg: element,
  v_flex: element,
  h_flex: element,
  run: () => {},
  props: () => ({}),
  closeOverlay: () => {},
  openOverlay: () => {},
  theme: () => ({}),
  keys: () => [],
  terminals: () => [],
  spaces: () => [],
  panes: () => [],
  exec: async () => ({ code: 0, stdout: "", stderr: "" }),
  settings: () => ({}),
  h2: async () => "",
  notify: () => {},
};

function menuProps(over = {}) {
  return { tab: "pane", target: { pane: "p1", terminal: "t7" }, overlay: "o1", ...over };
}

function loadItems(over: any, terminalsList: any[], panesList: any[]) {
  const values2 = {
    ...values,
    props: () => menuProps(over),
    terminals: () => terminalsList,
    panes: () => panesList,
  };
  return new Function(
    ...Object.keys(values2),
    `${source.replace(/^import .*;\n/gm, "").replace("export default class Menu", "class Menu")}; return items;`,
  )(...Object.values(values2));
}

const pane = { pane: "p1", terminal: "t7", tab: "tab1", structured: false, splitView: false };

test("menu shows Release mouse tracking only while mouseTracking is on", () => {
  const tracking = [{ address: "t7", acp: false, mouseTracking: true, labels: {}, program: { key: "agy" } }];
  const list = loadItems({}, tracking, [pane])(menuProps(), null);
  const release = list.find((it: any[]) => it[1] === "terminal.release_mouse");
  expect(release).toBeDefined();
  expect(release![2]).toEqual({ terminal: "t7" });

  const notTracking = [{ address: "t7", acp: false, mouseTracking: false, labels: {}, program: { key: "agy" } }];
  const list2 = loadItems({}, notTracking, [pane])(menuProps(), null);
  expect(list2.find((it: any[]) => it[1] === "terminal.release_mouse")).toBeUndefined();
});

test("menu keeps right-click items intact alongside the release item", () => {
  const tracking = [{ address: "t7", acp: false, mouseTracking: true, labels: {}, program: { key: "agy" } }];
  const list = loadItems({}, tracking, [pane])(menuProps(), null);
  const rightClick = list.find((it: any[]) => it[1] === "terminal.right_click");
  expect(rightClick).toBeDefined();
  const releaseIdx = list.findIndex((it: any[]) => it[1] === "terminal.release_mouse");
  const rightClickIdx = list.findIndex((it: any[]) => it[1] === "terminal.right_click");
  expect(Math.abs(releaseIdx - rightClickIdx)).toBe(1);
});

test("menu omits the release item for ACP agents", () => {
  const tracking = [{ address: "t7", acp: true, mouseTracking: true, labels: {} }];
  const list = loadItems({}, tracking, [pane])(menuProps(), null);
  expect(list.find((it: any[]) => it[1] === "terminal.release_mouse")).toBeUndefined();
});
