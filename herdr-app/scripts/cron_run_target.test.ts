import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import * as runTarget from "../defaults/mods/cron/run_target.js";
import * as machinesMod from "../defaults/mods/cron/machines.js";
import * as runsPaneMod from "../defaults/mods/cron/runs_pane.js";

const {
  splitMachineAddress,
  runTargetOf,
  resolveExistingRunTarget,
  focusResolvedTarget,
  jumpToAgentTooltip,
  runRowTooltip,
  pickFocusedAgent,
} = runTarget;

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

// A trimmed copy of cron.test.ts's loadCronPanel (that file is a test entry, so
// importing it here would double-register its tests in `bun test`), with the
// host snapshot getters and run()/setShared() recording the jump tests need.
async function loadPanel(opts: {
  lang?: string;
  spaces?: Array<Record<string, any>>;
  focused?: Record<string, any>;
  agents?: Array<Record<string, any>>;
  terminals?: Array<Record<string, any>>;
  panes?: Array<Record<string, any>>;
  shared?: Record<string, any>;
} = {}) {
  const model = await import("../defaults/mods/cron/model.js");
  const groups = await import("../defaults/mods/cron/groups.js");
  const src = readFileSync(MOD_PATH, "utf8");
  const stripped = src
    .replace(/^import\s+[\s\S]*?;\s*$/gm, "")
    .replace(/export\s+default\s+class\s+/, "class ");
  const runCalls: Array<{ name: string; args: any }> = [];
  const sharedState: Record<string, any> = { ...(opts.shared ?? {}) };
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
    agents: opts.agents ? () => opts.agents! : undefined,
    terminals: opts.terminals ? () => opts.terminals! : undefined,
    panes: opts.panes ? () => opts.panes! : undefined,
    spaces: () => opts.spaces ?? [{ id: "s1", active: true, folder: "/tmp/demo-repo", machine: null }],
    machines: () => [{ name: null, layout: "ready" }],
    focused: () => opts.focused ?? { space: "s1" },
    theme: () => ({
      background: "#111", raised: "#1a1a1a", border: "#333", foreground: "#eee",
      muted: "#999", dim: "#777", hover: "#222", selection: "#2a2a3a",
      accent: "#5b8def", success: "#4ec95f", warning: "#e5a93c", danger: "#e5534b",
    }),
    settings: () => ({ language: opts.lang ?? "zh-CN" }),
    h2: async () => ({ code: 0, stdout: "{}", stderr: "" }),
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
  return { panel, cx, runCalls, sharedState };
}

describe("cron run history jumps to existing agent", () => {
  test("pure helpers: split, fallback target, and resolution rules", () => {
    expect(splitMachineAddress("ubuntu-wsl/t10n")).toEqual({ machine: "ubuntu-wsl", local: "t10n" });
    expect(splitMachineAddress("  t3 ")).toEqual({ machine: null, local: "t3" });
    expect(splitMachineAddress("")).toEqual({ machine: null, local: "" });

    // runTargetOf prefers the recorded target, else the job's live active_target for that very run.
    expect(runTargetOf({ target: " a3 " }, [])).toBe("a3");
    expect(runTargetOf({ run_id: "r5", job_id: "c1", status: "running" }, [
      { id: "c1", active_run_id: "r5", active_target: " a8 " },
      { id: "c2", active_run_id: "r9", active_target: "a1" },
    ])).toBe("a8");
    expect(runTargetOf({ run_id: "r6", job_id: "c1", status: "running" }, [
      { id: "c1", active_run_id: "r5", active_target: "a8" },
    ])).toBe("");
    expect(runTargetOf({ run_id: "r7", job_id: "c1", status: "completed" }, [
      { id: "c1", active_run_id: "r7", active_target: "a8" },
    ])).toBe("");

    const snap = (over: Record<string, any> = {}) => ({
      machine: null, agents: [] as any[], terminals: [] as any[], panes: [] as any[], trashed: [] as any[], ...over,
    });
    // Bare address is machine-qualified; trashed and ended targets resolve to null.
    expect(resolveExistingRunTarget("t10n", snap({ machine: "ubuntu-wsl", agents: [{ address: "ubuntu-wsl/t10n", pane: "p1", status: "idle" }] })))
      .toMatchObject({ address: "ubuntu-wsl/t10n", raw: "t10n", hasPane: true, inAgents: true });
    expect(resolveExistingRunTarget("a5", snap({ trashed: [{ address: "a5" }] }))).toBeNull();
    expect(resolveExistingRunTarget("a6", snap({ terminals: [{ address: "a6", state: "live", labels: { "herdr.trashed": "1" } }] }))).toBeNull();
    expect(resolveExistingRunTarget("a7", snap({ agents: [{ address: "a7", status: "ended" }] }))).toBeNull();
    expect(resolveExistingRunTarget("t8", snap({ terminals: [{ address: "t8", state: "finished", labels: {} }] }))).toBeNull();
    expect(resolveExistingRunTarget("", snap())).toBeNull();
    expect(resolveExistingRunTarget("  ", snap())).toBeNull();
    // Unmounted live CLI terminal: not ACP, no pane, not in agents -> terminal.keep path.
    const cli = resolveExistingRunTarget("t12", snap({ terminals: [{ address: "t12", state: "running", labels: {} }] }));
    expect(cli).toMatchObject({ address: "t12", isAcp: false, hasPane: false, inAgents: false });
    // Display name prefers custom_name and bare a* addresses count as ACP.
    expect(resolveExistingRunTarget("a3", snap({ agents: [{ address: "a3", status: "idle", custom_name: "巡检" }] })))
      .toMatchObject({ displayName: "巡检", isAcp: true });

    // focusResolvedTarget routes by mounting and syncs agents.selected.
    const runCalls: Array<{ name: string; args: any }> = [];
    const sharedState: Record<string, any> = {};
    expect(focusResolvedTarget(cli, { run: (n: string, a: any) => runCalls.push({ name: n, args: a }), setShared: (k: string, v: any) => (sharedState[k] = v) })).toBe(true);
    expect(runCalls).toEqual([{ name: "terminal.keep", args: { terminal: "t12", place: "tab" } }]);
    expect(sharedState["agents.selected"]).toBe("t12");
    expect(focusResolvedTarget(null, { run: () => {} })).toBe(false);

    expect(jumpToAgentTooltip({ address: "a3", displayName: "巡检" }, (en: string) => en)).toBe("Jump to Agent a3 (巡检)");
    expect(runRowTooltip(false, { address: "a3" }, (en: string) => en)).toContain("jump to Agent a3");
    expect(runRowTooltip(true, { address: "a3" }, (_en: string, zh: string) => zh)).toBe("点击展开查看执行输出");
    expect(pickFocusedAgent([{ address: "a1", status: "idle" }], { terminal: "t9" }, null)).toBeNull();
    expect(pickFocusedAgent([{ address: "a1", status: "idle" }], { terminal: "a1" }, null)).toBe("a1");
  });

  test("live agent: badge, row expand, and output viewer all jump; collapse does not", async () => {
    const { panel, cx, runCalls, sharedState } = await loadPanel({
      agents: [{ address: "a3", status: "idle", pane: "p9", custom_name: "巡检 Agent" }],
      terminals: [{ address: "a3", state: "live", labels: {} }],
      panes: [{ pane: "p9", terminal: "a3" }],
    });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r1", job_id: "c1", status: "completed", trigger: "scheduled", target: "a3", started_at: "2026-12-03T09:00:00+08:00", output_preview: "ok" },
    ];

    // Collapsed row: clickable accent pill jumps without expanding.
    const tree = panel.render(cx);
    const badge = findById(tree, "cron-run-target-r1");
    expect(badge).not.toBeNull();
    expect(collectTexts(badge)).toContain("a3 ↗");
    badge.calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([{ name: "agent.focus", args: { terminal: "a3" } }]);
    expect(sharedState["agents.selected"]).toBe("a3");
    expect(panel.selectedRunId).toBeNull();

    // Clicking the collapsed row expands output AND jumps.
    findById(tree, "cron-run-row-r1").calls.on_click[0]({}, cx);
    expect(panel.selectedRunId).toBe("r1");
    expect(panel.runOutputCollapsed).toBe(false);
    expect(runCalls.filter((c) => c.name === "agent.focus")).toHaveLength(2);

    // Expanded output viewer offers a jump button which jumps via agent.focus.
    const expanded = panel.render(cx);
    const focusAgent = findById(expanded, "cron-output-focus-agent");
    expect(focusAgent).not.toBeNull();
    focusAgent.calls.on_click[0]({}, cx);
    expect(runCalls.filter((c) => c.name === "agent.focus")).toHaveLength(3);
    expect(runCalls[2]).toEqual({ name: "agent.focus", args: { terminal: "a3" } });

    // Clicking the expanded row collapses WITHOUT jumping.
    findById(expanded, "cron-run-row-r1").calls.on_click[0]({}, cx);
    expect(panel.runOutputCollapsed).toBe(true);
    expect(panel.selectedRunId).toBeNull();
    expect(runCalls.filter((c) => c.name === "agent.focus")).toHaveLength(3);
  });

  test("cleaned-up agent stays plain text and never jumps", async () => {
    const { panel, cx, runCalls } = await loadPanel({ agents: [], terminals: [], panes: [] });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r9", job_id: "c1", status: "completed", trigger: "manual", target: "a99", started_at: "2026-12-03T09:00:00+08:00", output_preview: "done" },
    ];
    const tree = panel.render(cx);
    expect(findById(tree, "cron-run-target-r9")).toBeNull();
    expect(collectTexts(tree)).toContain("[a99]");
    findById(tree, "cron-run-row-r9").calls.on_click[0]({}, cx);
    expect(panel.selectedRunId).toBe("r9");
    expect(runCalls).toHaveLength(0);
    const expanded = panel.render(cx);
    expect(findById(expanded, "cron-output-focus-agent")).toBeNull();
    expect(findById(expanded, "cron-output-viewer")).not.toBeNull();
  });

  test("trashed agents (shared trash list or herdr.trashed label) are treated as gone", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      agents: [],
      panes: [],
      terminals: [
        { address: "a5", state: "live", labels: {} },
        { address: "a6", state: "live", labels: { "herdr.trashed": "1" } },
      ],
      shared: { "agents.trash": [{ address: "a5" }] },
    });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r5", job_id: "c1", status: "completed", trigger: "manual", target: "a5", started_at: "2026-12-03T09:00:00+08:00" },
      { run_id: "r6", job_id: "c1", status: "completed", trigger: "manual", target: "a6", started_at: "2026-12-03T09:10:00+08:00" },
    ];
    const tree = panel.render(cx);
    expect(findById(tree, "cron-run-target-r5")).toBeNull();
    expect(findById(tree, "cron-run-target-r6")).toBeNull();
    expect(collectTexts(tree)).toContain("[a5]");
    expect(collectTexts(tree)).toContain("[a6]");
    findById(tree, "cron-run-row-r5").calls.on_click[0]({}, cx);
    findById(tree, "cron-run-row-r6").calls.on_click[0]({}, cx);
    expect(runCalls).toHaveLength(0);
  });

  test("ended ACP agent still mounted in panes() jumps via agent.focus", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      agents: [],
      panes: [{ pane: "p7", terminal: "a7", acp: true, status: "ended" }],
      terminals: [{ address: "a7", state: "ended", status: "ended", labels: {} }],
    });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r7", job_id: "c1", status: "completed", trigger: "scheduled", target: "a7", started_at: "2026-12-03T09:00:00+08:00" },
    ];
    const tree = panel.render(cx);
    expect(findById(tree, "cron-run-target-r7")).not.toBeNull();
    findById(tree, "cron-run-target-r7").calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([{ name: "agent.focus", args: { terminal: "a7" } }]);
  });

  test("remote/WSL bare target is machine-qualified before jumping", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      spaces: [{ id: "s_wsl", active: true, folder: "/home/u/herdr2", machine: "ubuntu-wsl" }],
      focused: { space: "s_wsl" },
      agents: [{ address: "ubuntu-wsl/t10n", pane: "ubuntu-wsl/p1", status: "idle" }],
      terminals: [],
      panes: [],
    });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r10", job_id: "c1", machine: "ubuntu-wsl", status: "completed", trigger: "manual", target: "t10n", started_at: "2026-12-03T09:00:00+08:00" },
    ];
    const tree = panel.render(cx);
    const badge = findById(tree, "cron-run-target-r10");
    expect(badge).not.toBeNull();
    badge.calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([{ name: "agent.focus", args: { terminal: "ubuntu-wsl/t10n" } }]);
  });

  test("unmounted live CLI terminal jumps via terminal.keep as a tab", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      agents: [],
      panes: [],
      terminals: [{ address: "t12", state: "running", labels: {} }],
    });
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r12", job_id: "c1", status: "completed", trigger: "manual", target: "t12", started_at: "2026-12-03T09:00:00+08:00" },
    ];
    const tree = panel.render(cx);
    expect(findById(tree, "cron-run-target-r12")).not.toBeNull();
    findById(tree, "cron-run-target-r12").calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([{ name: "terminal.keep", args: { terminal: "t12", place: "tab" } }]);
  });

  test("in-flight run without recorded target falls back to the job's active_target", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      agents: [{ address: "a8", status: "working" }],
      terminals: [],
      panes: [],
    });
    panel.jobs = [{ id: "c1", name: "巡检", kind: "acp", agent: "claude", state: "scheduled", enabled: true, running: true, active_run_id: "r5", active_target: "a8" }];
    panel.selectedJobId = "c1";
    panel.runs = [
      { run_id: "r5", job_id: "c1", status: "running", trigger: "scheduled", started_at: "2026-12-03T09:00:00+08:00" },
      { run_id: "r6", job_id: "c1", status: "running", trigger: "scheduled", started_at: "2026-12-03T09:05:00+08:00" },
    ];
    const tree = panel.render(cx);
    expect(findById(tree, "cron-run-target-r5")).not.toBeNull();
    expect(collectTexts(findById(tree, "cron-run-target-r5"))).toContain("a8 ↗");
    // r6 is not the job's active run, so no fallback target renders.
    expect(findById(tree, "cron-run-target-r6")).toBeNull();
    findById(tree, "cron-run-target-r5").calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([{ name: "agent.focus", args: { terminal: "a8" } }]);
  });

  test("trash view rows do not auto-jump on expand, but explicit controls still jump", async () => {
    const { panel, cx, runCalls } = await loadPanel({
      agents: [{ address: "a3", status: "idle" }],
      terminals: [],
      panes: [],
    });
    panel.selectedJobId = "c1";
    panel.runsViewMode = "trash";
    panel.trashedRuns = [
      { run_id: "rt1", job_id: "c1", status: "completed", trigger: "manual", target: "a3", started_at: "2026-12-03T09:00:00+08:00", trashed_at_ms: Date.now(), output_preview: "x" },
    ];
    const tree = panel.render(cx);
    // Expanding a trashed row must not auto-jump.
    findById(tree, "cron-trash-row-rt1").calls.on_click[0]({}, cx);
    expect(panel.selectedRunId).toBe("rt1");
    expect(runCalls).toHaveLength(0);
    // The trash-view badge id and the output viewer button still jump explicitly.
    const expanded = panel.render(cx);
    const badge = findById(expanded, "cron-trash-target-rt1");
    expect(badge).not.toBeNull();
    badge.calls.on_click[0]({}, cx);
    const focusAgent = findById(expanded, "cron-output-focus-agent");
    expect(focusAgent).not.toBeNull();
    focusAgent.calls.on_click[0]({}, cx);
    expect(runCalls).toEqual([
      { name: "agent.focus", args: { terminal: "a3" } },
      { name: "agent.focus", args: { terminal: "a3" } },
    ]);
  });
});
