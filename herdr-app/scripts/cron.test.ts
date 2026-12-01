import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  AGENT_CATALOG_KEY,
  CRON_AGENT_PRESETS,
  SCHEDULE_PRESETS,
  effortLabels,
  normalizeAgentCatalog,
  catalogForPreset,
  previewScheduleInput,
  buildCronPromptContext,
} from "../defaults/mods/cron/model.js";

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

async function loadCronPanel(opts: {
  lang?: string;
  h2Handler?: (args: string[]) => Promise<{ code: number; stdout: string; stderr: string }>;
} = {}) {
  const src = readFileSync(MOD_PATH, "utf8");
  const stripped = src
    .replace(/^import\s+[\s\S]*?;\s*$/gm, "")
    .replace(/export\s+default\s+class\s+/, "class ");
  const h2Calls: string[][] = [];
  const runCalls: Array<{ name: string; args: any }> = [];

  class View {}
  const div = () => makeNode("div");
  const svg = (path: string) => makeNode("svg", { path });
  const v_flex = () => makeNode("v_flex");
  const h_flex = () => makeNode("h_flex");
  const v_resizable = (id: string) => makeNode("v_resizable").id(id);
  const resizable_panel = () => makeNode("resizable_panel");
  const Scrollbar = { vertical: (id: string) => makeNode("scrollbar", { id }) };
  const InputState = {
    new(cfg?: any) {
      let val = "";
      return {
        placeholder: cfg?.placeholder ?? "",
        value: () => val,
        set_value: (v: string) => { val = String(v ?? ""); },
        on: () => {},
      };
    },
  };
  const TextareaState = {
    new(cfg?: any) {
      let val = "";
      return {
        placeholder: cfg?.placeholder ?? "",
        value: () => val,
        set_value: (v: string) => { val = String(v ?? ""); },
        set_auto_grow: () => {},
        on: () => {},
      };
    },
  };
  const Input = { new: (state: any) => makeNode("input", { state }) };
  const Textarea = { new: (state: any) => makeNode("textarea", { state }) };

  const h2 = async (args: string[]) => {
    h2Calls.push(args);
    if (opts.h2Handler) return opts.h2Handler(args);
    return { code: 0, stdout: "{}", stderr: "" };
  };
  const run = (name: string, args?: any) => { runCalls.push({ name, args }); return null; };
  const notify = () => {};
  const checking = () => true;
  const spaces = () => [{ id: "s1", active: true, folder: "/tmp/demo-repo", machine: null }];
  const focused = () => ({ space: "s1" });
  const settings = () => ({ language: opts.lang ?? "zh-CN" });
  const theme = () => ({
    background: "#111", raised: "#1a1a1a", border: "#333", foreground: "#eee",
    muted: "#999", dim: "#777", hover: "#222", selection: "#2a2a3a",
    accent: "#5b8def", success: "#4ec95f", warning: "#e5a93c", danger: "#e5534b",
  });

  const sharedState: Record<string, any> = {};
  const shared = (key: string) => sharedState[key];
  const setShared = (key: string, val: any) => { sharedState[key] = val; };

  const factory = new Function(
    "View", "div", "svg", "v_flex", "h_flex", "v_resizable", "resizable_panel",
    "InputState", "Input", "TextareaState", "Textarea", "Scrollbar",
    "spaces", "focused", "theme", "settings", "h2", "checking", "run", "notify", "shared", "setShared",
    "AGENT_CATALOG_KEY", "CRON_AGENT_PRESETS", "SCHEDULE_PRESETS", "effortLabels",
    "normalizeAgentCatalog", "catalogForPreset", "previewScheduleInput", "buildCronPromptContext",
    `${stripped}\nreturn CronPanel;`,
  );
  const CronPanel = factory(
    View, div, svg, v_flex, h_flex, v_resizable, resizable_panel,
    InputState, Input, TextareaState, Textarea, Scrollbar,
    spaces, focused, theme, settings, h2, checking, run, notify, shared, setShared,
    AGENT_CATALOG_KEY, CRON_AGENT_PRESETS, SCHEDULE_PRESETS, effortLabels,
    normalizeAgentCatalog, catalogForPreset, previewScheduleInput, buildCronPromptContext,
  );
  const panel = new CronPanel();
  const cx = { focus_handle: () => ({}), notify: () => {}, stop_propagation: () => {}, timer: { every: () => {} } };
  panel.init({}, cx);
  return { panel, cx, h2Calls, runCalls };
}

describe("mods/cron panel", () => {
  test("renders jobs, run history, output viewer, and triggers cron CLI actions", async () => {
    const { panel, cx, h2Calls, runCalls } = await loadCronPanel({ lang: "zh-CN" });
    panel.jobs = [
      {
        id: "c1234567",
        name: "每日 CI 简报",
        kind: "acp",
        agent: "claude",
        state: "scheduled",
        enabled: true,
        running: false,
        schedule: { kind: "cron", display: "0 9 * * *" },
        next_run_at: "2026-12-01T09:00:00+08:00",
        last_status: "completed",
        prompt: "Summarize CI status",
        warm_target: "a3",
      },
    ];
    panel.selectedJobId = "c1234567";
    panel.runs = [
      {
        run_id: "r1111111",
        job_id: "c1234567",
        status: "completed",
        trigger: "scheduled",
        target: "a3",
        started_at: "2026-11-30T09:00:00+08:00",
        duration_ms: 4200,
        output_preview: "All checks green",
      },
    ];
    panel.selectedRunId = "r1111111";
    panel.outputContent = "# Scheduled Run\nAll checks passed";

    const tree = panel.render(cx);
    const texts = collectTexts(tree);
    expect(texts).toContain("定时任务");
    expect(texts).toContain("每日 CI 简报");
    expect(texts).toContain("ACP:claude");
    expect(texts).toContain("All checks green");
    expect(findById(tree, "cron-output-viewer")).not.toBeNull();

    // Clicking Inspect focuses the warm target a3.
    const focusBtn = findById(tree, "cron-focus-c1234567");
    expect(focusBtn).not.toBeNull();
    focusBtn.calls.on_click[0]({}, cx);
    expect(runCalls[0]).toEqual({ name: "agent.focus", args: { terminal: "a3" } });

    // Opening create form pre-fills workspace folder and allows switching ACP <-> CLI plane.
    panel.openCreateForm(cx);
    expect(panel.cwdInput.value()).toBe("/tmp/demo-repo");
    const formTree = panel.render(cx);
    expect(findById(formTree, "cron-form")).not.toBeNull();
    findById(formTree, "cron-kind-cli").calls.on_click[0]({}, cx);
    expect(panel.formKind).toBe("cli");

    panel.nameInput.set_value("Nightly Audit");
    panel.scheduleInput.set_value("0 2 * * *");
    panel.agentInput.set_value("codex");
    panel.promptInput.set_value("Run nightly audit");
    await panel.submitForm(cx);
    expect(h2Calls[0]).toEqual([
      "cron", "create", "0 2 * * *", "Run nightly audit",
      "--kind", "cli", "--agent", "codex",
      "--name", "Nightly Audit",
      "--cwd", "/tmp/demo-repo",
      "--json",
    ]);
  });
});
