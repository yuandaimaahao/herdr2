import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import * as model from "../defaults/mods/cron/model.js";
import * as groups from "../defaults/mods/cron/groups.js";
import * as runTarget from "../defaults/mods/cron/run_target.js";
import * as machinesMod from "../defaults/mods/cron/machines.js";
import * as runsPaneMod from "../defaults/mods/cron/runs_pane.js";
import { buildTaskDraftFromFlashNote } from "../defaults/mods/flash-note/model.js";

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

async function loadPanel(opts: {
  lang?: string;
  spaces?: Array<Record<string, any>>;
  machines?: Array<Record<string, any>>;
  focused?: Record<string, any>;
  agents?: Array<Record<string, any>>;
  shared?: Record<string, any>;
  h2Handler?: (args: string[]) => Promise<{ code: number; stdout: string; stderr: string }>;
} = {}) {
  const src = readFileSync(MOD_PATH, "utf8");
  const stripped = src
    .replace(/^import\s+[\s\S]*?;\s*$/gm, "")
    .replace(/export\s+default\s+class\s+/, "class ");
  const h2Calls: string[][] = [];
  const runCalls: Array<{ name: string; args: any }> = [];
  const sharedState: Record<string, any> = { ...(opts.shared ?? {}) };
  class View {}
  const makeState = () => {
    let val = "";
    return { value: () => val, set_value: (v: string) => { val = String(v ?? ""); }, on: () => {}, set_auto_grow: () => {}, focus: () => {} };
  };
  const ui = {
    div: () => makeNode("div"),
    svg: (path: string) => makeNode("svg", { path }),
    v_flex: () => makeNode("v_flex"),
    h_flex: () => makeNode("h_flex"),
    v_resizable: (id: string) => makeNode("v_resizable").id(id),
    resizable_panel: () => makeNode("resizable_panel"),
    InputState: { new: () => makeState() },
    TextareaState: { new: () => makeState() },
    Input: { new: (state: any) => makeNode("input", { state }) },
    Textarea: { new: (state: any) => makeNode("textarea", { state }) },
    Scrollbar: { vertical: (id: string) => makeNode("scrollbar", { id }) },
    TextView: { markdown: (id: string, markdown: string) => makeNode("text_view", { id, markdown }).id(id).child(markdown) },
  };
  const host = {
    agents: () => opts.agents ?? [],
    terminals: () => [],
    panes: () => [],
    spaces: () => opts.spaces ?? [{ id: "s_local", active: true, folder: "/local/app", machine: null }],
    machines: () => opts.machines ?? [{ name: null, layout: "ready" }, { name: "ubuntu-wsl", layout: "ready" }, { name: "devbox", layout: "unavailable" }],
    focused: () => opts.focused ?? { space: opts.spaces?.[0]?.id ?? "s_local" },
    theme: () => ({
      background: "#111", raised: "#1a1a1a", border: "#333", foreground: "#eee",
      muted: "#999", dim: "#777", hover: "#222", selection: "#2a2a3a",
      accent: "#5b8def", success: "#4ec95f", warning: "#e5a93c", danger: "#e5534b",
    }),
    settings: () => ({ language: opts.lang ?? "zh-CN" }),
    h2: async (args: string[]) => {
      h2Calls.push(args);
      if (opts.h2Handler) return opts.h2Handler(args);
      return { code: 0, stdout: "{}", stderr: "" };
    },
    checking: () => true,
    run: (name: string, args?: any) => { runCalls.push({ name, args }); return null; },
    notify: () => {},
    shared: (key: string) => sharedState[key],
    setShared: (key: string, val: any) => { sharedState[key] = val; },
  };
  const names = [
    "View", ...Object.keys(ui), ...Object.keys(host),
    ...Object.keys(model), ...Object.keys(groups), ...Object.keys(runTarget),
    ...Object.keys(machinesMod), ...Object.keys(runsPaneMod),
  ];
  const args = [
    View, ...Object.values(ui), ...Object.values(host),
    ...Object.values(model), ...Object.values(groups), ...Object.values(runTarget),
    ...Object.values(machinesMod), ...Object.values(runsPaneMod),
  ];
  const CronPanel = new Function(...names, `${stripped}\nreturn CronPanel;`)(...args);
  const panel = new CronPanel();
  const cx = { focus_handle: () => ({}), notify: () => {}, stop_propagation: () => {}, timer: { every: () => {} } };
  panel.init({}, cx);
  return { panel, cx, h2Calls, runCalls, sharedState };
}

describe("cron multi-device execution & isolation", () => {
  test("groupJobsByWorkspace isolates identical cwd paths on different devices", () => {
    const spaces = [
      { id: "s_local", name: "Repo Local", folder: "/home/dev/repo", machine: null },
      { id: "s_wsl", name: "Repo WSL", folder: "/home/dev/repo", machine: "ubuntu-wsl" },
    ];
    const jobs = [
      { id: "j_local", cwd: "/home/dev/repo" },
      { id: "j_wsl", cwd: "/home/dev/repo", machine: "ubuntu-wsl" },
      { id: "j_box", cwd: "/home/dev/repo", machine: "devbox" },
      { id: "j_un_local" },
      { id: "j_un_wsl", machine: "ubuntu-wsl" },
    ];
    const grouped = groups.groupJobsByWorkspace(jobs, spaces, {}, false);
    expect(grouped.map((g: any) => g.key)).toEqual([
      "sp:s_local",
      "sp:s_wsl",
      "cwd:devbox:/home/dev/repo",
      "unassigned",
      "unassigned:ubuntu-wsl",
    ]);
    expect(grouped[0].jobs.map((j: any) => j.id)).toEqual(["j_local"]);
    expect(grouped[1].jobs.map((j: any) => j.id)).toEqual(["j_wsl"]);
    expect(grouped[2].jobs.map((j: any) => j.id)).toEqual(["j_box"]);
    expect(grouped[3].jobs.map((j: any) => j.id)).toEqual(["j_un_local"]);
    expect(grouped[4].jobs.map((j: any) => j.id)).toEqual(["j_un_wsl"]);
  });

  test("device filter bar filters tasks, pre-selects device in create form, and switches cwd per device", async () => {
    const { panel, cx, h2Calls } = await loadPanel({
      spaces: [
        { id: "s_local", active: true, folder: "D:/work/app", machine: null },
        { id: "s_wsl", active: false, folder: "/home/u/herdr2", machine: "ubuntu-wsl" },
      ],
      machines: [
        { name: null, layout: "ready" },
        { name: "ubuntu-wsl", layout: "ready" },
        { name: "devbox", layout: "unavailable" },
      ],
      h2Handler: async (args) => {
        if (args[1] === "create") {
          return { code: 0, stdout: JSON.stringify({ id: "c_new1", seq: 2, name: "WSL Check" }), stderr: "" };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    });
    panel.jobs = [
      { id: "c_loc", seq: 1, name: "Local Job", kind: "acp", agent: "claude", state: "scheduled", enabled: true, running: false, cwd: "D:/work/app", schedule: { kind: "manual", display: "手动执行" } },
      { id: "c_wsl", seq: 1, name: "WSL Job", machine: "ubuntu-wsl", kind: "acp", agent: "codex", state: "scheduled", enabled: true, running: false, cwd: "/home/u/herdr2", schedule: { kind: "manual", display: "手动执行" } },
    ];

    const allTree = panel.render(cx);
    expect(findById(allTree, "cron-device-filter-bar")).not.toBeNull();
    expect(findById(allTree, "cron-dev-filter-all")).not.toBeNull();
    expect(findById(allTree, "cron-dev-filter-local")).not.toBeNull();
    expect(findById(allTree, "cron-dev-filter-ubuntu-wsl")).not.toBeNull();
    expect(findById(allTree, "cron-dev-filter-devbox")).not.toBeNull();
    expect(findById(allTree, "cron-job-c_loc")).not.toBeNull();
    expect(findById(allTree, "cron-job-c_wsl")).not.toBeNull();

    // Filter to ubuntu-wsl: only WSL job stays visible.
    findById(allTree, "cron-dev-filter-ubuntu-wsl").calls.on_click[0]({}, cx);
    const wslOnly = panel.render(cx);
    expect(findById(wslOnly, "cron-job-c_loc")).toBeNull();
    expect(findById(wslOnly, "cron-job-c_wsl")).not.toBeNull();

    // Clicking "+ New" while filtered on ubuntu-wsl pre-selects ubuntu-wsl and its space folder.
    panel.openCreateForm(cx);
    expect(panel.formMachine).toBe("ubuntu-wsl");
    expect(panel.cwdInput.value()).toBe("/home/u/herdr2");

    // Switching device in the form to Local swaps default cwd to Local's space folder.
    const formTree = panel.render(cx);
    expect(findById(formTree, "cron-form-device-section")).not.toBeNull();
    findById(formTree, "cron-form-dev-local").calls.on_click[0]({}, cx);
    expect(panel.formMachine).toBeNull();
    expect(panel.cwdInput.value()).toBe("D:/work/app");

    // Switch back to ubuntu-wsl and submit -> sends `--on ubuntu-wsl` even though active space is Local!
    findById(panel.render(cx), "cron-form-dev-ubuntu-wsl").calls.on_click[0]({}, cx);
    expect(panel.formMachine).toBe("ubuntu-wsl");
    expect(panel.cwdInput.value()).toBe("/home/u/herdr2");
    panel.nameInput.set_value("WSL Check");
    panel.scheduleInput.set_value("manual");
    panel.promptInput.set_value("Run tests on WSL");
    await panel.performSubmit();
    expect(h2Calls[0]).toContain("create");
    expect(h2Calls[0]).toContain("--on");
    expect(h2Calls[0][h2Calls[0].indexOf("--on") + 1]).toBe("ubuntu-wsl");
  });

  test("editing a task and changing its device migrates it (creates on target then removes from source)", async () => {
    const { panel, cx, h2Calls } = await loadPanel({
      spaces: [
        { id: "s_local", active: true, folder: "D:/work/app", machine: null },
        { id: "s_wsl", active: false, folder: "/home/u/herdr2", machine: "ubuntu-wsl" },
      ],
      machines: [
        { name: null, layout: "ready" },
        { name: "ubuntu-wsl", layout: "ready" },
      ],
      h2Handler: async (args) => {
        if (args[1] === "create") {
          return { code: 0, stdout: JSON.stringify({ id: "c_migrated", seq: 7, name: "Nightly" }), stderr: "" };
        }
        return { code: 0, stdout: JSON.stringify({ removed: "c_old", name: "Nightly" }), stderr: "" };
      },
    });

    const localJob = {
      id: "c_old",
      seq: 1,
      name: "Nightly",
      kind: "acp",
      agent: "claude",
      state: "paused",
      enabled: false,
      paused_reason: "maintenance",
      running: false,
      cwd: "D:/work/app",
      prompt: "Audit repo",
      schedule: { kind: "cron", display: "每天早上9点", expr: "0 9 * * *" },
    };
    panel.jobs = [localJob];
    panel.openEditForm(localJob, cx);
    expect(panel.formMachine).toBeNull();
    expect(panel.formInitialMachine).toBeNull();

    const editTree = panel.render(cx);
    expect(findById(editTree, "cron-form-migrate-notice")).toBeNull();

    // Pick ubuntu-wsl in the edit form -> shows migration warning & updates default cwd.
    findById(editTree, "cron-form-dev-ubuntu-wsl").calls.on_click[0]({}, cx);
    expect(panel.formMachine).toBe("ubuntu-wsl");
    expect(panel.cwdInput.value()).toBe("/home/u/herdr2");
    expect(findById(panel.render(cx), "cron-form-migrate-notice")).not.toBeNull();

    const ok = await panel.performSubmit();
    expect(ok).toBe(true);
    expect(h2Calls).toHaveLength(2);
    // 1st call: create on ubuntu-wsl preserving paused state.
    expect(h2Calls[0]).toContain("create");
    expect(h2Calls[0]).toContain("--paused");
    expect(h2Calls[0]).toContain("--on");
    expect(h2Calls[0][h2Calls[0].indexOf("--on") + 1]).toBe("ubuntu-wsl");
    // 2nd call: remove old job from local (no --on).
    expect(h2Calls[1]).toEqual(["cron", "rm", "c_old", "--json"]);
  });

  test("job actions route to job.machine even when active space is another device, and run-current enforces device match", async () => {
    const { panel, cx, h2Calls } = await loadPanel({
      spaces: [{ id: "s_local", active: true, folder: "D:/work/app", machine: null }],
      focused: { space: "s_local", terminal: "a1", agent: "a1" },
      agents: [{ address: "a1", status: "idle", focused: true }],
      machines: [{ name: null, layout: "ready" }, { name: "ubuntu-wsl", layout: "ready" }],
    });
    const wslJob = {
      id: "c_wsl1",
      seq: 2,
      name: "WSL Build",
      machine: "ubuntu-wsl",
      kind: "acp",
      agent: "claude",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: { kind: "manual", display: "手动执行" },
    };
    panel.jobs = [wslJob];

    // Run in New Agent routes to ubuntu-wsl despite active space being Local!
    await panel.actOnJob("run-new", wslJob, cx);
    expect(h2Calls[0]).toEqual(["cron", "run", "c_wsl1", "--mode", "new", "--on", "ubuntu-wsl", "--json"]);

    // Run in Current rejects local agent a1 for an ubuntu-wsl task with an explicit device mismatch error!
    await panel.actOnJob("run-current", wslJob, cx);
    expect(panel.error).toContain("ubuntu-wsl");
    expect(h2Calls).toHaveLength(1);
  });

  test("flash-note task draft carries machine and pre-selects target device in CronPanel", async () => {
    const draft = buildTaskDraftFromFlashNote({
      title: "远程巡检",
      text: "检查构建机磁盘空间",
      cwd: "/home/u/aosp",
      machine: "build-srv",
      isZh: true,
    });
    expect(draft?.machine).toBe("build-srv");

    const { panel } = await loadPanel({
      spaces: [{ id: "s_local", active: true, folder: "D:/work", machine: null }],
      machines: [{ name: null, layout: "ready" }, { name: "build-srv", layout: "ready" }],
      shared: { [model.CRON_DRAFT_KEY]: draft },
    });
    expect(panel.formOpen).toBe(true);
    expect(panel.formMachine).toBe("build-srv");
    expect(panel.cwdInput.value()).toBe("/home/u/aosp");
  });

  test("formatCopyTaskCode qualifies remote tasks and keeps local tasks bare", () => {
    expect(machinesMod.formatCopyTaskCode({ seq: 3, machine: null })).toBe("#3");
    expect(machinesMod.formatCopyTaskCode({ seq: 3, machine: "ubuntu-wsl" })).toBe("ubuntu-wsl/#3");
    expect(machinesMod.formatCopyTaskCode({ seq: 0, machine: "ubuntu-wsl" })).toBe("");
  });
});
