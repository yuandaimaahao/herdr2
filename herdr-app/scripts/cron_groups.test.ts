import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  SPACE_MARK,
  groupJobsByWorkspace,
  normalizeWorkspacePath,
  renderGroupedJobsList,
  statusColor,
  withAlpha,
} from "../defaults/mods/cron/groups.js";
import * as runTarget from "../defaults/mods/cron/run_target.js";
import * as machinesMod from "../defaults/mods/cron/machines.js";
import * as runsPaneMod from "../defaults/mods/cron/runs_pane.js";

const MOD_PATH = resolve(import.meta.dir, "../defaults/mods/cron/main.js");

function makeNode(tag: string, initial?: Record<string, any>) {
  const node: any = { tag, nodeId: null, kids: [], calls: {}, props: initial ?? {} };
  const proxy: any = new Proxy(node, {
    get(target, prop) {
      if (prop in target) return target[prop];
      return (...args: any[]) => {
        if (prop === "id") target.nodeId = args[0];
        else if (prop === "child") target.kids.push(args[0]);
        else if (prop === "children" && Array.isArray(args[0])) target.kids.push(...args[0]);
        else if (prop === "when") {
          if (args[0] && typeof args[1] === "function") args[1](proxy);
        } else if (typeof prop === "string") {
          target.calls[prop] ??= [];
          target.calls[prop].push(...args);
        }
        return proxy;
      };
    },
  });
  return proxy;
}

function findById(root: any, id: string): any {
  if (!root || typeof root !== "object") return null;
  if (root.nodeId === id) return root;
  for (const child of root.kids ?? []) {
    const hit = findById(child, id);
    if (hit) return hit;
  }
  return null;
}

function collectTexts(root: any, out: string[] = []): string[] {
  if (typeof root === "string") {
    out.push(root);
    return out;
  }
  if (!root || typeof root !== "object") return out;
  for (const child of root.kids ?? []) collectTexts(child, out);
  return out;
}

function svgPaths(root: any, out: string[] = []): string[] {
  if (!root || typeof root !== "object") return out;
  if (root.tag === "svg" && typeof root.props?.path === "string") out.push(root.props.path);
  for (const child of root.kids ?? []) svgPaths(child, out);
  return out;
}

// A trimmed copy of cron.test.ts's loadCronPanel (that file is a test entry, so
// importing it here would double-register its tests in `bun test`).
async function loadPanel(opts: {
  lang?: string;
  spaces?: Array<Record<string, any>>;
  shared?: Record<string, any>;
} = {}) {
  const model = await import("../defaults/mods/cron/model.js");
  const src = readFileSync(MOD_PATH, "utf8");
  const stripped = src
    .replace(/^import\s+[\s\S]*?;\s*$/gm, "")
    .replace(/export\s+default\s+class\s+/, "class ");
  class View {}
  const ui = {
    div: () => makeNode("div"),
    svg: (path: string) => makeNode("svg", { path }),
    v_flex: () => makeNode("v_flex"),
    h_flex: () => makeNode("h_flex"),
    v_resizable: (id: string) => makeNode("v_resizable").id(id),
    resizable_panel: () => makeNode("resizable_panel"),
    InputState: { new: (cfg?: any) => ({ placeholder: cfg?.placeholder ?? "", value: () => "", set_value: () => {}, on: () => {} }) },
    TextareaState: { new: (cfg?: any) => ({ placeholder: cfg?.placeholder ?? "", value: () => "", set_value: () => {}, set_auto_grow: () => {}, focus: () => {}, on: () => {} }) },
    Input: { new: (state: any) => makeNode("input", { state }) },
    Textarea: { new: (state: any) => makeNode("textarea", { state }) },
    Scrollbar: { vertical: (id: string) => makeNode("scrollbar", { id }) },
    TextView: { markdown: (id: string, markdown: string) => makeNode("text_view", { id, markdown }).id(id).child(markdown) },
  };
  const host = {
    agents: () => [],
    terminals: () => [],
    panes: () => [],
    spaces: () => opts.spaces ?? [],
    machines: () => [{ name: null, layout: "ready" }],
    focused: () => ({ space: opts.spaces?.[0]?.id ?? null }),
    theme: () => ({
      background: "#111", raised: "#1a1a1a", border: "#333", foreground: "#eee",
      muted: "#999", dim: "#777", hover: "#222", accent: "#5b8def",
      success: "#4ec95f", warning: "#e5a93c", danger: "#e5534b",
    }),
    settings: () => ({ language: opts.lang ?? "en" }),
    h2: async () => ({ code: 0, stdout: "{}", stderr: "" }),
    checking: () => true,
    run: () => null,
    notify: () => {},
    shared: (key: string) => opts.shared?.[key],
    setShared: () => {},
  };
  const names = [
    "View", ...Object.keys(ui), ...Object.keys(host),
    ...Object.keys(model), "renderGroupedJobsList", "statusColor", "withAlpha",
    ...Object.keys(runTarget),
    ...Object.keys(machinesMod),
    ...Object.keys(runsPaneMod),
  ];
  const args = [View, ...Object.values(ui), ...Object.values(host), ...Object.values(model), renderGroupedJobsList, statusColor, withAlpha, ...Object.values(runTarget), ...Object.values(machinesMod), ...Object.values(runsPaneMod)];
  const CronPanel = new Function(...names, `${stripped}\nreturn CronPanel;`)(...args);
  const panel = new CronPanel();
  const cx = { focus_handle: () => ({}), notify: () => {}, stop_propagation: () => {}, timer: { every: () => {} } };
  panel.init({}, cx);
  return { panel, cx };
}

describe("cron workspace grouping", () => {
  test("normalizeWorkspacePath trims, unifies separators, and case-folds drive paths", () => {
    expect(normalizeWorkspacePath("  /tmp/repo/// ")).toBe("/tmp/repo");
    expect(normalizeWorkspacePath("C:\\Users\\Dev\\App\\")).toBe("c:/users/dev/app");
    expect(normalizeWorkspacePath("c:/users/dev/app")).toBe("c:/users/dev/app");
    expect(normalizeWorkspacePath("/")).toBe("/");
    expect(normalizeWorkspacePath("C:\\")).toBe("c:/");
    expect(normalizeWorkspacePath("")).toBe("");
    expect(normalizeWorkspacePath("   ")).toBe("");
  });

  test("groupJobsByWorkspace orders space groups by spaces() index with colors", () => {
    const spaces = [
      { id: "s2", name: "Second", folder: "/work/second/", machine: null, active: false },
      { id: "s1", name: "First", folder: "/work/first", machine: null, active: true },
    ];
    // First job matches the later space: order must follow spaces() index, not job order.
    const jobs = [
      { id: "j1", cwd: "/work/first/" },
      { id: "j2", cwd: "/work/second" },
      { id: "j3", cwd: "/work/first" },
    ];
    const groups = groupJobsByWorkspace(jobs, spaces, { s1: "ansi2", s2: "#ff8800" }, false);
    expect(groups.map((g: any) => g.key)).toEqual(["sp:s2", "sp:s1"]);
    expect(groups[0]).toMatchObject({ spaceId: "s2", label: "Second", color: "#ff8800", rank: 0 });
    expect(groups[1]).toMatchObject({ spaceId: "s1", label: "First", color: "ansi2", rank: 1 });
    expect(groups[1].jobs.map((j: any) => j.id)).toEqual(["j1", "j3"]);
    expect(groups.map((g: any) => g.slug)).toEqual(["s2", "s1"]);
  });

  test("cwd groups normalize paths (incl. Windows) and disambiguate duplicate basenames", () => {
    const jobs = [
      { id: "a", cwd: "/a/app" },
      { id: "b", cwd: "C:\\work\\App" },
      { id: "c", cwd: "/b/app/" },
    ];
    const groups = groupJobsByWorkspace(jobs, [{ id: "s1", folder: "c:/work/app" }], {}, false);
    // /a/app and /b/app share the basename; the Windows cwd matches the open space instead.
    expect(groups.map((g: any) => g.key)).toEqual(["sp:s1", "cwd:/a/app", "cwd:/b/app"]);
    expect(groups.map((g: any) => g.label)).toEqual(["App", "a/app", "b/app"]);
    expect(groups[0].jobs.map((j: any) => j.id)).toEqual(["b"]);

    // Slugs stay unique even when different paths sanitize identically.
    const collide = groupJobsByWorkspace([{ id: "x", cwd: "/a b" }, { id: "y", cwd: "/a-b" }], [], {}, false);
    expect(new Set(collide.map((g: any) => g.slug)).size).toBe(2);

    // A space without a name falls back to the folder basename.
    const unnamed = groupJobsByWorkspace([{ id: "z", cwd: "/work/zed" }], [{ id: "s9", folder: "/work/zed" }], {}, false);
    expect(unnamed[0].label).toBe("zed");
  });

  test("unassigned group goes last and running/failed counts are computed per group", () => {
    const jobs = [
      { id: "u1" },
      { id: "r1", cwd: "/work/first", running: true },
      { id: "f1", cwd: "/work/first", state: "failed" },
      { id: "f2", cwd: "/work/first", last_status: "timeout" },
      { id: "u2", cwd: "   " },
    ];
    const groups = groupJobsByWorkspace(jobs, [{ id: "s1", name: "First", folder: "/work/first" }], {}, false);
    expect(groups.map((g: any) => g.key)).toEqual(["sp:s1", "unassigned"]);
    expect(groups[0]).toMatchObject({ runningCount: 1, failedCount: 2 });
    expect(groups[0].jobs.map((j: any) => j.id)).toEqual(["r1", "f1", "f2"]);
    expect(groups[1]).toMatchObject({ unassigned: true, label: "No workspace", path: "" });
    expect(groups[1].jobs.map((j: any) => j.id)).toEqual(["u1", "u2"]);
    expect(groupJobsByWorkspace([{}], [], {}, true)[0].label).toBe("未指定工作区");
  });

  test("renderGroupedJobsList uses space mark colors and safe defaults", () => {
    expect(SPACE_MARK.ansi2).toBe("#3fae6a");
    expect(statusColor("failed", { danger: "#e5534b" })).toBe("#e5534b");
    expect(statusColor("running", {})).toBe("#e5a93c");
    expect(withAlpha("#123456", "80")).toBe("#12345680");
    expect(withAlpha("#12345680", "80")).toBe("#12345680");
    expect(withAlpha("red", "80")).toBeNull();
    const t = { border: "#333", dim: "#777", raised: "#1a1a1a", hover: "#222", foreground: "#eee" };
    const rows = renderGroupedJobsList(
      { div: () => makeNode("div"), svg: (p: string) => makeNode("svg", { path: p }), v_flex: () => makeNode("v_flex"), h_flex: () => makeNode("h_flex") },
      {
        jobs: [{ id: "j1", cwd: "/w" }],
        spaces: [{ id: "s1", name: "W", folder: "/w" }],
        spaceColors: { s1: "ansi6" },
        foldedGroups: new Set(),
        onToggleGroup: () => {},
        renderJobRow: (job: any) => makeNode("div").id(`cron-job-${job.id}`),
        theme: t,
        isZh: false,
      },
    );
    expect(rows).toHaveLength(1);
    expect(findById(rows[0], "cron-ws-group-s1")).not.toBeNull();
    expect(findById(rows[0], "cron-ws-body-s1")).not.toBeNull();
    expect(findById(rows[0], "cron-job-j1")).not.toBeNull();
    expect(svgPaths(rows[0])).toContain("mods/workspace-chrome/chevron-down.svg");
  });

  test("CronPanel folds and unfolds a workspace group on header click", async () => {
    const { panel, cx } = await loadPanel({
      spaces: [
        { id: "s1", name: "Web", folder: "/work/web", machine: null, active: true },
        { id: "s2", name: "Tools", folder: "/opt/tools", machine: null, active: false },
      ],
    });
    panel.jobs = [
      { id: "c1111111", name: "Web check", kind: "acp", agent: "claude", state: "scheduled", enabled: true, running: false, cwd: "/work/web", schedule: { kind: "cron", display: "9am" } },
      { id: "c2222222", name: "Tool run", kind: "cli", argv: ["make"], state: "scheduled", enabled: true, running: false, cwd: "/opt/tools", schedule: { kind: "cron", display: "hourly" } },
    ];

    const open = panel.render(cx);
    expect(findById(open, "cron-ws-group-s1")).not.toBeNull();
    expect(findById(open, "cron-ws-body-s1")).not.toBeNull();
    expect(findById(open, "cron-job-c1111111")).not.toBeNull();
    expect(svgPaths(findById(open, "cron-ws-group-s1"))).toContain("mods/workspace-chrome/chevron-down.svg");

    // First click folds: header + count stay, body and job row disappear, chevron points right.
    findById(open, "cron-ws-group-s1").calls.on_click[0]({}, cx);
    expect(panel.foldedGroups.has("sp:s1")).toBe(true);
    const folded = panel.render(cx);
    const foldedHeader = findById(folded, "cron-ws-group-s1");
    expect(foldedHeader).not.toBeNull();
    expect(collectTexts(foldedHeader)).toContain("1");
    expect(svgPaths(foldedHeader)).toContain("mods/workspace-chrome/chevron-right.svg");
    expect(findById(folded, "cron-ws-body-s1")).toBeNull();
    expect(findById(folded, "cron-job-c1111111")).toBeNull();
    // The other workspace group stays expanded.
    expect(findById(folded, "cron-ws-body-s2")).not.toBeNull();
    expect(findById(folded, "cron-job-c2222222")).not.toBeNull();

    // Second click unfolds again.
    findById(folded, "cron-ws-group-s1").calls.on_click[0]({}, cx);
    expect(panel.foldedGroups.has("sp:s1")).toBe(false);
    const reopened = panel.render(cx);
    expect(findById(reopened, "cron-ws-body-s1")).not.toBeNull();
    expect(findById(reopened, "cron-job-c1111111")).not.toBeNull();
  });
});
