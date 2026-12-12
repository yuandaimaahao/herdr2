import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  AGENT_CATALOG_KEY,
  CRON_DRAFT_KEY,
  CRON_AGENT_PRESETS,
  SCHEDULE_PRESETS,
  effortLabels,
  normalizeAgentCatalog,
  catalogForPreset,
  previewScheduleInput,
  buildCronPromptContext,
  formatTrashAge,
  formatDateTime,
  formatScheduleRule,
  formatJobNextRun,
  formatRelativeCountdown,
  describeCronExpr,
  formatIntervalRule,
  parseNaturalSchedulePreview,
  extractInitialScheduleInput,
  resolveFormScheduleRule,
  isManualScheduleInput,
  formatTaskCode,
  stripMachineAgentPreset,
  sanitizeCronOutputText,
  sanitizeCronPreviewText,
} from "../defaults/mods/cron/model.js";
import { renderGroupedJobsList, statusColor, withAlpha } from "../defaults/mods/cron/groups.js";
import * as runTargetMod from "../defaults/mods/cron/run_target.js";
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

async function loadCronPanel(opts: {
  lang?: string;
  focused?: Record<string, any>;
  spaces?: Array<Record<string, any>>;
  machines?: Array<Record<string, any>>;
  agents?: Array<Record<string, any>>;
  terminals?: Array<Record<string, any>>;
  panes?: Array<Record<string, any>>;
  shared?: Record<string, any>;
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
  const TextView = {
    markdown: (id: string, markdown: string, options?: any) =>
      makeNode("text_view", { id, markdown, options }).id(id).child(markdown),
  };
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
        focus: () => {},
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
  const spaces = () => opts.spaces ?? [{ id: "s1", active: true, folder: "/tmp/demo-repo", machine: null }];
  const machines = () => opts.machines ?? [{ name: null, layout: "ready" }];
  const focused = () => opts.focused ?? { space: "s1" };
  const agents = opts.agents ? () => opts.agents! : undefined;
  const terminals = opts.terminals ? () => opts.terminals! : undefined;
  const panes = opts.panes ? () => opts.panes! : undefined;
  const settings = () => ({ language: opts.lang ?? "zh-CN" });
  const theme = () => ({
    background: "#111", raised: "#1a1a1a", border: "#333", foreground: "#eee",
    muted: "#999", dim: "#777", hover: "#222", selection: "#2a2a3a",
    accent: "#5b8def", success: "#4ec95f", warning: "#e5a93c", danger: "#e5534b",
  });

  const sharedState: Record<string, any> = { ...(opts.shared ?? {}) };
  const shared = (key: string) => sharedState[key];
  const setShared = (key: string, val: any) => { sharedState[key] = val; };

  const factory = new Function(
    "View", "div", "svg", "v_flex", "h_flex", "v_resizable", "resizable_panel",
    "InputState", "Input", "TextareaState", "Textarea", "Scrollbar", "TextView",
    "agents", "terminals", "panes", "spaces", "machines", "focused", "theme", "settings", "h2", "checking", "run", "notify", "shared", "setShared",
    "AGENT_CATALOG_KEY", "CRON_DRAFT_KEY", "CRON_AGENT_PRESETS", "SCHEDULE_PRESETS", "effortLabels",
    "normalizeAgentCatalog", "catalogForPreset", "previewScheduleInput", "buildCronPromptContext", "formatTrashAge",
    "formatDateTime", "formatScheduleRule", "formatJobNextRun",
    "extractInitialScheduleInput", "resolveFormScheduleRule", "isManualScheduleInput", "formatTaskCode", "stripMachineAgentPreset",
    "sanitizeCronOutputText", "sanitizeCronPreviewText",
    "renderGroupedJobsList", "statusColor", "withAlpha",
    ...Object.keys(runTargetMod),
    ...Object.keys(machinesMod),
    ...Object.keys(runsPaneMod),
    `${stripped}\nreturn CronPanel;`,
  );
  const CronPanel = factory(
    View, div, svg, v_flex, h_flex, v_resizable, resizable_panel,
    InputState, Input, TextareaState, Textarea, Scrollbar, TextView,
    agents, terminals, panes, spaces, machines, focused, theme, settings, h2, checking, run, notify, shared, setShared,
    AGENT_CATALOG_KEY, CRON_DRAFT_KEY, CRON_AGENT_PRESETS, SCHEDULE_PRESETS, effortLabels,
    normalizeAgentCatalog, catalogForPreset, previewScheduleInput, buildCronPromptContext, formatTrashAge,
    formatDateTime, formatScheduleRule, formatJobNextRun,
    extractInitialScheduleInput, resolveFormScheduleRule, isManualScheduleInput, formatTaskCode, stripMachineAgentPreset,
    sanitizeCronOutputText, sanitizeCronPreviewText,
    renderGroupedJobsList, statusColor, withAlpha,
    ...Object.values(runTargetMod),
    ...Object.values(machinesMod),
    ...Object.values(runsPaneMod),
  );
  const panel = new CronPanel();
  const cx = { focus_handle: () => ({}), notify: () => {}, stop_propagation: () => {}, timer: { every: () => {} } };
  panel.init({}, cx);
  return { panel, cx, h2Calls, runCalls, sharedState };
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
    expect(texts).toContain("任务");
    expect(texts).not.toContain("定时任务");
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

  test("supports run history delete, recycle bin view, restore, purge, and empty trash", async () => {
    const { panel, cx, h2Calls } = await loadCronPanel({
      lang: "zh-CN",
      h2Handler: async (args) => {
        const sub = args[1];
        if (sub === "run-trash") {
          return { code: 0, stdout: JSON.stringify({ run_ids: ["r1111111"], count: 1, deleted_files: 0, trashed_count: 1 }), stderr: "" };
        }
        if (sub === "run-restore") {
          return { code: 0, stdout: JSON.stringify({ run_ids: ["r1111111"], count: 1, deleted_files: 0, trashed_count: 0 }), stderr: "" };
        }
        if (sub === "run-purge") {
          return { code: 0, stdout: JSON.stringify({ run_ids: ["r2222222"], count: 1, deleted_files: 1, trashed_count: 0 }), stderr: "" };
        }
        if (sub === "runs-empty-trash") {
          return { code: 0, stdout: JSON.stringify({ run_ids: ["r1111111", "r2222222"], count: 2, deleted_files: 2, trashed_count: 0 }), stderr: "" };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    });

    const now = Date.now();
    expect(formatTrashAge(now - 20_000, now, true)).toBe("刚刚");
    expect(formatTrashAge(now - 5 * 60_000, now, false)).toBe("5m ago");
    expect(formatTrashAge(now - 2 * 3600_000, now, true)).toBe("2 小时前");

    panel.selectedJobId = "c1234567";
    panel.runs = [
      {
        run_id: "r0000000",
        job_id: "c1234567",
        status: "running",
        trigger: "manual",
        started_at: "2026-12-01T10:00:00+08:00",
      },
      {
        run_id: "r1111111",
        job_id: "c1234567",
        status: "completed",
        trigger: "scheduled",
        started_at: "2026-11-30T09:00:00+08:00",
        duration_ms: 4200,
        output_path: "/tmp/r1111111.md",
        output_preview: "All checks green",
      },
    ];
    panel.selectedRunId = "r1111111";
    panel.outputContent = "# Archived Run Output";
    panel.trashedCount = 0;

    // Active mode: running row has no trash button; finished row & output viewer have trash buttons; header has Clear & Recycle bin.
    const activeTree = panel.render(cx);
    expect(findById(activeTree, "cron-run-trash-r0000000")).toBeNull();
    expect(findById(activeTree, "cron-run-trash-r1111111")).not.toBeNull();
    expect(findById(activeTree, "cron-runs-clear")).not.toBeNull();
    expect(findById(activeTree, "cron-runs-recycle")).not.toBeNull();
    expect(findById(activeTree, "cron-output-trash")).not.toBeNull();

    // Move r1111111 to recycle bin.
    await findById(activeTree, "cron-run-trash-r1111111").calls.on_click[0]({}, cx);
    expect(h2Calls[0]).toEqual(["cron", "run-trash", "r1111111", "--json"]);
    expect(panel.runs.map((r: any) => r.run_id)).toEqual(["r0000000"]);
    expect(panel.trashedCount).toBe(1);

    // Switch to Recycle Bin mode with 2 trashed runs.
    panel.trashedRuns = [
      {
        run_id: "r1111111",
        job_id: "c1234567",
        status: "completed",
        trigger: "scheduled",
        started_at: "2026-11-30T09:00:00+08:00",
        output_path: "/tmp/r1111111.md",
        output_preview: "All checks green",
        trashed_at_ms: now - 120_000,
      },
      {
        run_id: "r2222222",
        job_id: "c1234567",
        status: "failed",
        trigger: "manual",
        started_at: "2026-11-29T09:00:00+08:00",
        output_path: "/tmp/r2222222.md",
        error: "exit code 1",
        trashed_at_ms: now - 3600_000,
      },
    ];
    panel.trashedCount = 2;
    panel.setRunsViewMode("trash", cx);
    panel.outputContent = "# Trashed Run Output";

    const trashTree = panel.render(cx);
    expect(findById(trashTree, "cron-runs-back")).not.toBeNull();
    expect(findById(trashTree, "cron-trash-row-r1111111")).not.toBeNull();
    expect(findById(trashTree, "cron-trash-restore-r1111111")).not.toBeNull();
    expect(findById(trashTree, "cron-trash-purge-r2222222")).not.toBeNull();
    expect(findById(trashTree, "cron-trash-restore-all")).not.toBeNull();
    expect(findById(trashTree, "cron-trash-empty")).not.toBeNull();
    expect(findById(trashTree, "cron-output-restore")).not.toBeNull();
    expect(findById(trashTree, "cron-output-purge")).not.toBeNull();

    // Two-step purge confirmation for r2222222.
    findById(trashTree, "cron-trash-purge-r2222222").calls.on_click[0]({}, cx);
    expect(panel.confirmPurgeRunId).toBe("r2222222");
    const confirmPurgeTree = panel.render(cx);
    expect(findById(confirmPurgeTree, "cron-trash-purge-confirm-r2222222")).not.toBeNull();
    await findById(confirmPurgeTree, "cron-trash-purge-confirm-r2222222").calls.on_click[0]({}, cx);
    expect(h2Calls[1]).toEqual(["cron", "run-purge", "r2222222", "--json"]);
    expect(panel.trashedRuns.map((r: any) => r.run_id)).toEqual(["r1111111"]);

    // Restore r1111111 from recycle bin.
    const afterPurgeTree = panel.render(cx);
    await findById(afterPurgeTree, "cron-trash-restore-r1111111").calls.on_click[0]({}, cx);
    expect(h2Calls[2]).toEqual(["cron", "run-restore", "r1111111", "--json"]);
    expect(panel.trashedRuns.length).toBe(0);

    // Empty trash two-step confirmation.
    panel.trashedRuns = [
      { run_id: "r3333333", job_id: "c1234567", status: "completed", trigger: "manual", started_at: "2026-11-28T09:00:00+08:00", trashed_at_ms: now },
    ];
    panel.trashedCount = 1;
    const beforeEmptyTree = panel.render(cx);
    findById(beforeEmptyTree, "cron-trash-empty").calls.on_click[0]({}, cx);
    expect(panel.confirmEmptyTrash).toBe(true);
    const confirmEmptyTree = panel.render(cx);
    await findById(confirmEmptyTree, "cron-trash-empty-confirm").calls.on_click[0]({}, cx);
    expect(h2Calls[3]).toEqual(["cron", "runs-empty-trash", "--job", "c1234567", "--json"]);
    expect(panel.trashedRuns.length).toBe(0);
    expect(panel.trashedCount).toBe(0);
  });

  test("formats schedule rules and next run times accurately and supports resizing edit form vs job list", async () => {
    // 1) Pure formatter checks: once, interval, cron, seconds precision, relative countdown.
    expect(formatIntervalRule(300, true)).toBe("每 5 分钟");
    expect(formatIntervalRule(3600, true)).toBe("每小时");
    expect(formatIntervalRule(5400, true)).toBe("每 1 小时 30 分钟");
    expect(formatIntervalRule(30, false)).toBe("Every 30s");

    expect(describeCronExpr("0 9 * * 1-5", true)).toBe("每个工作日 09:00");
    expect(describeCronExpr("0 9-18/2 * * 1-5", true)).toBe("每个工作日 09:00-18:00 每 2 小时");
    expect(describeCronExpr("30 14 * * 1,3,5", true)).toBe("每周一、三、五 14:30");
    expect(describeCronExpr("0 9,21 * * *", true)).toBe("每天 09:00、21:00");
    expect(describeCronExpr("0 9 * * 1-5", false)).toBe("Weekdays 09:00");

    const baseMs = Date.parse("2026-12-01T14:01:50+08:00");
    const fireMs = baseMs + 5 * 60_000; // 14:06:50+08:00
    const onceFormatted = formatDateTime("2026-12-01T14:06:50+08:00", fireMs);
    expect(onceFormatted).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:50$/);

    const onceJob = {
      id: "c_once",
      name: "提交代码",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: { kind: "once", display: "5分钟钟后执行", run_at: "2026-12-01T14:06:50+08:00", run_at_ms: fireMs },
      next_run_at: "2026-12-01T14:06:50+08:00",
      next_run_at_ms: fireMs,
    };
    const onceRule = formatScheduleRule(onceJob, true);
    expect(onceRule.label).toBe(`单次 · ${onceFormatted}`);
    expect(onceRule.label).not.toContain("5分钟钟后执行");

    const onceNext = formatJobNextRun(onceJob, baseMs, true);
    expect(onceNext.text).toBe(`下次: ${onceFormatted} (5分钟后)`);
    expect(formatRelativeCountdown(baseMs + 95_000, baseMs, true)).toBe("1分35秒后");

    const completedOnce = { ...onceJob, state: "completed", enabled: false, next_run_at: null, next_run_at_ms: null, last_run_at_ms: fireMs };
    expect(formatJobNextRun(completedOnce, fireMs + 60_000, true).text).toContain("已结束");

    const pausedJob = { ...onceJob, state: "paused", enabled: false, next_run_at: null, next_run_at_ms: null };
    expect(formatJobNextRun(pausedJob, baseMs, true).text).toBe("下次: 已暂停");

    // 2) Resizable split between edit form, job list, and run history.
    const { panel, cx, h2Calls } = await loadCronPanel({ lang: "zh-CN" });
    panel.jobs = [
      {
        id: "c_cron1",
        name: "每日巡检",
        kind: "acp",
        agent: "claude",
        state: "scheduled",
        enabled: true,
        running: false,
        schedule: { kind: "cron", display: "0 9 * * 1-5", expr: "0 9 * * 1-5" },
        next_run_at: "2026-12-02T09:00:00+08:00",
        next_run_at_ms: Date.parse("2026-12-02T09:00:00+08:00"),
      },
    ];

    const closedTree = panel.render(cx);
    expect(findById(closedTree, "cron-split")).not.toBeNull();
    expect(findById(closedTree, "cron-split-with-form")).toBeNull();
    expect(findById(closedTree, "cron-job-rule-c_cron1")).not.toBeNull();
    expect(findById(closedTree, "cron-job-next-c_cron1")).not.toBeNull();
    expect(collectTexts(findById(closedTree, "cron-job-rule-c_cron1"))).toContain("每个工作日 09:00");

    panel.openEditForm(panel.jobs[0], cx);
    const openTree = panel.render(cx);
    const formSplit = findById(openTree, "cron-split-with-form");
    expect(formSplit).not.toBeNull();
    expect(formSplit.kids.length).toBe(3);
    // Simulate dragging divider between edit form and job list.
    formSplit.calls.on_resize[0]([420, 210, 180]);
    expect(panel.formHeight).toBe(420);
    expect(panel.topHeight).toBe(210);

    // Editing prompt only (without modifying schedule) omits `--schedule` to avoid shifting next_run_at.
    panel.promptInput.set_value("Updated prompt");
    await panel.submitForm(cx);
    expect(h2Calls[0]).not.toContain("--schedule");
  });

  test("splits schedule edit UI into Parsed Rule column and Natural Language input column", async () => {
    const baseMs = Date.parse("2026-12-01T14:00:00+08:00");
    // 1) Pure deterministic local parser checks
    const zhWorkday = parseNaturalSchedulePreview("每个工作日早上9点", true, baseMs);
    expect(zhWorkday.status).toBe("parsed");
    expect(zhWorkday.kind).toBe("cron");
    expect(zhWorkday.expr).toBe("0 9 * * 1-5");
    expect(zhWorkday.label).toBe("每个工作日 09:00");

    const zhWindow = parseNaturalSchedulePreview("工作日 9:00-18:00 每2小时", true, baseMs);
    expect(zhWindow.status).toBe("parsed");
    expect(zhWindow.expr).toBe("0 9-18/2 * * 1-5");
    expect(zhWindow.label).toBe("每个工作日 09:00-18:00 每 2 小时");

    const zhInterval = parseNaturalSchedulePreview("每15分钟", true, baseMs);
    expect(zhInterval.status).toBe("parsed");
    expect(zhInterval.kind).toBe("interval");
    expect(zhInterval.label).toBe("每 15 分钟");
    expect(zhInterval.expr).toBe("every 15m");

    const zhDelay = parseNaturalSchedulePreview("10分钟后", true, baseMs);
    expect(zhDelay.status).toBe("parsed");
    expect(zhDelay.kind).toBe("once");
    expect(zhDelay.label).toBe(formatDateTime(null, baseMs + 600_000));

    const freeForm = parseNaturalSchedulePreview("等我下班前提醒我检查部署", true, baseMs);
    expect(freeForm.status).toBe("needs_ai");

    // 2) Edit form on a one-shot job with raw ISO timestamp: Parsed Rule shows readable time, NL input is clean
    const fireMs = Date.parse("2026-12-01T14:06:50+08:00");
    const onceIsoJob = {
      id: "c_once_iso",
      name: "一次性发布检查",
      kind: "acp",
      agent: "claude",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: {
        kind: "once",
        display: "once at 2026-12-01 14:06:50",
        run_at: "2026-12-01T14:06:50+08:00",
        run_at_ms: fireMs,
      },
      next_run_at: "2026-12-01T14:06:50+08:00",
      next_run_at_ms: fireMs,
      prompt: "Check release",
    };
    expect(extractInitialScheduleInput(onceIsoJob)).toBe("");

    const onceNlJob = {
      ...onceIsoJob,
      id: "c_once_nl",
      schedule: {
        kind: "once",
        display: "10分钟后",
        run_at: "2026-12-01T14:06:50+08:00",
        run_at_ms: fireMs,
      },
    };
    expect(extractInitialScheduleInput(onceNlJob)).toBe("10分钟后");

    const { panel, cx, h2Calls } = await loadCronPanel({ lang: "zh-CN" });
    panel.openEditForm(onceIsoJob, cx);
    expect(panel.scheduleInput.value()).toBe("");

    const editTree = panel.render(cx);
    expect(findById(editTree, "cron-schedule-columns")).not.toBeNull();
    expect(findById(editTree, "cron-schedule-rule-col")).not.toBeNull();
    expect(findById(editTree, "cron-schedule-input-col")).not.toBeNull();
    expect(findById(editTree, "cron-input-schedule")).not.toBeNull();

    const ruleTexts = collectTexts(findById(editTree, "cron-schedule-rule-box"));
    expect(ruleTexts).toContain("单次");
    expect(ruleTexts).toContain(formatDateTime("2026-12-01T14:06:50+08:00", fireMs));

    // Typing a new natural-language schedule live-updates the Parsed Rule column and submits `--schedule`.
    panel.scheduleInput.set_value("每个工作日早上9点");
    const updatedTree = panel.render(cx);
    const updatedRuleTexts = collectTexts(findById(updatedTree, "cron-schedule-rule-box"));
    expect(updatedRuleTexts).toContain("Cron");
    expect(updatedRuleTexts).toContain("每个工作日 09:00");
    expect(updatedRuleTexts).toContain("0 9 * * 1-5");

    await panel.submitForm(cx);
    expect(h2Calls[0]).toContain("--schedule");
    expect(h2Calls[0]).toContain("每个工作日早上9点");

    // Verify resolveFormScheduleRule handles AI result cleanly
    const aiRule = resolveFormScheduleRule({
      input: "每个工作日 09:00-18:00 每2小时",
      aiResult: {
        schedule: "0 9-18/2 * * 1-5",
        description: "每个工作日 09:00-18:00 每2小时",
        nextRunAt: "2026-12-01T16:00:00+08:00",
        summary: "已优化为工作日每2小时",
        appliedText: "每个工作日 09:00-18:00 每2小时",
      },
      isZh: true,
      nowMs: baseMs,
    });
    expect(aiRule.status).toBe("ai");
    expect(aiRule.kindTag).toBe("AI · Cron");
    expect(aiRule.primary).toBe("每个工作日 09:00-18:00 每 2 小时");
    expect(aiRule.expr).toBe("0 9-18/2 * * 1-5");
  });

  test("supports manual-only schedule rule, unique task number badges, and current vs new Agent run actions", async () => {
    expect(isManualScheduleInput("手动执行")).toBe(true);
    expect(isManualScheduleInput("manual")).toBe(true);
    expect(isManualScheduleInput("every 5m")).toBe(false);
    expect(SCHEDULE_PRESETS[0].zh).toBe("手动执行");
    expect(SCHEDULE_PRESETS[0].label).toBe("Manual");

    const parsedManual = parseNaturalSchedulePreview("手动执行", true);
    expect(parsedManual.status).toBe("parsed");
    expect(parsedManual.kind).toBe("manual");
    expect(parsedManual.label).toBe("手动执行");

    const manualJob = {
      id: "c_manual1",
      seq: 7,
      name: "按需代码审查",
      kind: "acp",
      agent: "claude",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: { kind: "manual", display: "手动执行" },
      next_run_at: null,
      next_run_at_ms: null,
      prompt: "Review staged diff",
    };
    expect(formatTaskCode(manualJob)).toBe("#7");
    expect(formatScheduleRule(manualJob, true).label).toBe("手动执行");
    expect(formatJobNextRun(manualJob, Date.now(), true).text).toContain("仅手动触发");

    const { panel, cx, h2Calls } = await loadCronPanel({
      lang: "zh-CN",
      focused: { space: "s1", agent: "a2", terminal: "a2" },
    });
    panel.jobs = [manualJob];

    const tree = panel.render(cx);
    const texts = collectTexts(tree);
    expect(texts).toContain("任务");
    expect(texts).toContain("#7");
    expect(texts).toContain("手动");
    expect(texts).toContain("手动执行");
    expect(findById(tree, "cron-job-code-c_manual1")).not.toBeNull();
    // Manual tasks have no timer to pause.
    expect(findById(tree, "cron-pause-c_manual1")).toBeNull();
    // With an active Agent focused (`a2`), both "当前 Agent 执行" and "新开 Agent 执行" actions are rendered.
    const runCurBtn = findById(tree, "cron-run-current-c_manual1");
    const runNewBtn = findById(tree, "cron-run-c_manual1");
    expect(runCurBtn).not.toBeNull();
    expect(runNewBtn).not.toBeNull();

    await runCurBtn.calls.on_click[0]({}, cx);
    expect(h2Calls[0]).toEqual(["cron", "run", "c_manual1", "--mode", "current", "--target", "a2", "--json"]);

    await runNewBtn.calls.on_click[0]({}, cx);
    expect(h2Calls[1]).toEqual(["cron", "run", "c_manual1", "--mode", "new", "--json"]);

    // Clicking the "手动执行" preset in the create form populates manual schedule and renders "手动" tag.
    panel.openCreateForm(cx);
    const formTree = panel.render(cx);
    findById(formTree, "cron-sched-0").calls.on_click[0]({}, cx);
    expect(panel.scheduleInput.value()).toBe("手动执行");
    const manualFormTree = panel.render(cx);
    const ruleTexts = collectTexts(findById(manualFormTree, "cron-schedule-rule-box"));
    expect(ruleTexts).toContain("手动");
    expect(ruleTexts).toContain("手动执行");
  });

  test("optimizes prompt vertical spacing, disables Run in Current without a selected agent, strips WSL prefix, closes agents on run delete, and consumes flash-note drafts", async () => {
    const job = {
      id: "c_opt1",
      seq: 3,
      name: "提交代码",
      kind: "cli",
      agent: "claude",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: { kind: "manual", display: "手动执行" },
      prompt: "herdr2 项目提交代码",
    };

    // 1) No live agent selected (only a plain shell terminal focused): "当前 Agent 执行" is rendered disabled/greyed out & unclickable.
    const noAgent = await loadCronPanel({
      lang: "zh-CN",
      focused: { space: "s1", terminal: "t1", agent: null },
      agents: [],
      terminals: [{ address: "t1", state: "live" }],
    });
    noAgent.panel.jobs = [job];
    const disabledTree = noAgent.panel.render(noAgent.cx);
    const disabledBtn = findById(disabledTree, "cron-run-current-c_opt1");
    expect(disabledBtn).not.toBeNull();
    expect(collectTexts(disabledBtn)).toContain("当前 Agent 执行");
    expect(disabledBtn.calls.opacity).toEqual([0.5]);
    expect(disabledBtn.calls.on_click).toBeUndefined();
    expect(disabledBtn.calls.cursor_pointer).toBeUndefined();
    expect(findById(disabledTree, "cron-run-c_opt1")).not.toBeNull();

    // 2) Remote/WSL space with machine-qualified focused agent (`ubuntu-wsl/t9j`): clicking "当前 Agent 执行" strips prefix to `--target t9j --on ubuntu-wsl`.
    const wslPanel = await loadCronPanel({
      lang: "zh-CN",
      spaces: [{ id: "s_wsl", active: true, folder: "/home/u/herdr2", machine: "ubuntu-wsl" }],
      focused: { space: "s_wsl", terminal: "ubuntu-wsl/t9j", agent: "ubuntu-wsl/t9j" },
      agents: [{ address: "ubuntu-wsl/t9j", status: "idle", focused: true }],
    });
    wslPanel.panel.jobs = [{ ...job, machine: "ubuntu-wsl" }];
    const wslTree = wslPanel.panel.render(wslPanel.cx);
    const enabledBtn = findById(wslTree, "cron-run-current-c_opt1");
    expect(enabledBtn).not.toBeNull();
    expect(enabledBtn.calls.on_click).toBeDefined();
    await enabledBtn.calls.on_click[0]({ stop_propagation: () => {} }, wslPanel.cx);
    expect(wslPanel.h2Calls[0]).toEqual([
      "cron", "run", "c_opt1", "--mode", "current", "--target", "t9j", "--on", "ubuntu-wsl", "--json",
    ]);

    // 3) Deleting run history synchronously closes the associated agent in UI (`agent.purge`), skipping any actively running target.
    const deleteSync = await loadCronPanel({
      lang: "zh-CN",
      spaces: [{ id: "s_wsl", active: true, folder: "/home/u/herdr2", machine: "ubuntu-wsl" }],
      agents: [
        { address: "ubuntu-wsl/t10n", status: "idle" },
        { address: "ubuntu-wsl/a9", status: "working" },
      ],
      h2Handler: async () => ({
        code: 0,
        stdout: JSON.stringify({ run_ids: ["r1"], count: 1, deleted_files: 0, trashed_count: 1, closed_targets: ["t10n"] }),
        stderr: "",
      }),
    });
    deleteSync.panel.selectedJobId = "c_opt1";
    deleteSync.panel.runs = [
      { run_id: "r0", job_id: "c_opt1", machine: "ubuntu-wsl", status: "running", target: "a9", trigger: "manual", started_at: "2026-12-01T16:30:00+08:00" },
      { run_id: "r1", job_id: "c_opt1", machine: "ubuntu-wsl", status: "completed", target: "t10n", trigger: "manual", started_at: "2026-12-01T16:31:00+08:00" },
    ];
    await deleteSync.panel.performTrashRun(deleteSync.panel.runs[1], deleteSync.cx);
    expect(deleteSync.runCalls).toContainEqual({
      name: "agent.purge",
      args: { terminal: "ubuntu-wsl/t10n", confirmed: true },
    });
    expect(deleteSync.runCalls.some((c) => c.args?.terminal === "ubuntu-wsl/a9")).toBe(false);

    // 4) Prompt section spacing & Flash Note -> Task draft intake (defaults to 手动执行).
    const draftPanel = await loadCronPanel({
      lang: "zh-CN",
      shared: {
        [CRON_DRAFT_KEY]: {
          id: "fn-task-123",
          name: "清理旧日志",
          prompt: "检查并清理超过 7 天的构建日志",
          schedule: "手动执行",
          kind: "acp",
          agent: "codex",
          model: "gpt-5.4",
          effort: "high",
          cwd: "/tmp/demo-repo",
        },
      },
    });
    expect(draftPanel.panel.formOpen).toBe(true);
    expect(draftPanel.panel.nameInput.value()).toBe("清理旧日志");
    expect(draftPanel.panel.promptInput.value()).toBe("检查并清理超过 7 天的构建日志");
    expect(draftPanel.panel.scheduleInput.value()).toBe("手动执行");
    expect(draftPanel.panel.formAgent).toBe("codex");
    expect(draftPanel.panel.formModel).toBe("gpt-5.4");
    expect(draftPanel.panel.formEffort).toBe("high");
    expect(draftPanel.sharedState[CRON_DRAFT_KEY]).toBeNull();

    const formTree = draftPanel.panel.render(draftPanel.cx);
    const promptSection = findById(formTree, "cron-prompt-section");
    expect(promptSection).not.toBeNull();
    expect(promptSection.calls.my).toEqual([6]);
    expect(promptSection.calls.gap).toEqual([6]);
    const promptBox = findById(formTree, "cron-input-prompt");
    expect(promptBox).not.toBeNull();
    expect(promptBox.calls.min_h).toEqual([88]);
    expect(promptBox.calls.py).toEqual([10]);
  });

  test("strips machine prefix from agent preset on WSL edit, mode switch, create, and display while preserving paths", async () => {
    expect(stripMachineAgentPreset("ubuntu-wsl/claude", "ubuntu-wsl")).toBe("claude");
    expect(stripMachineAgentPreset("ubuntu-wsl/codex", null)).toBe("codex");
    expect(stripMachineAgentPreset("ubuntu-wsl/my-template", "ubuntu-wsl")).toBe("my-template");
    expect(stripMachineAgentPreset("/usr/local/bin/claude", "ubuntu-wsl")).toBe("/usr/local/bin/claude");
    expect(stripMachineAgentPreset("./scripts/claude", "ubuntu-wsl")).toBe("./scripts/claude");
    expect(stripMachineAgentPreset("~/bin/claude", "ubuntu-wsl")).toBe("~/bin/claude");
    expect(stripMachineAgentPreset("python3 scripts/agent.py", "ubuntu-wsl")).toBe("python3 scripts/agent.py");

    const wslPanel = await loadCronPanel({
      lang: "zh-CN",
      spaces: [{ id: "s_wsl", active: true, folder: "/home/u/herdr2", machine: "ubuntu-wsl" }],
      focused: { space: "s_wsl" },
    });

    // Simulate legacy/prefixed job returned for a WSL space (e.g. from older remote core or persisted data).
    const prefixedJob = {
      id: "c3a5e497e",
      seq: 4,
      name: "夜间巡检",
      machine: "ubuntu-wsl",
      kind: "acp",
      agent: "ubuntu-wsl/claude",
      state: "scheduled",
      enabled: true,
      running: false,
      schedule: { kind: "manual", display: "手动执行" },
      cwd: "/home/u/herdr2",
      prompt: "检查项目状态",
    };
    wslPanel.panel.jobs = [prefixedJob];

    // 1) Job list badge displays clean `ACP:claude` instead of `ACP:ubuntu-wsl/claude`.
    const listTree = wslPanel.panel.render(wslPanel.cx);
    const listTexts = collectTexts(listTree);
    expect(listTexts).toContain("ACP:claude");
    expect(listTexts).not.toContain("ACP:ubuntu-wsl/claude");

    // 2) Opening Edit echoes bare `"claude"`, switches ACP -> CLI, and submits `--agent claude --on ubuntu-wsl`.
    wslPanel.panel.openEditForm(prefixedJob, wslPanel.cx);
    expect(wslPanel.panel.formAgent).toBe("claude");
    expect(wslPanel.panel.agentInput.value()).toBe("claude");

    const editTree = wslPanel.panel.render(wslPanel.cx);
    findById(editTree, "cron-kind-cli").calls.on_click[0]({}, wslPanel.cx);
    expect(wslPanel.panel.formKind).toBe("cli");

    await wslPanel.panel.submitForm(wslPanel.cx);
    expect(wslPanel.h2Calls[0]).toContain("--kind");
    expect(wslPanel.h2Calls[0]).toContain("cli");
    const agentFlagIdx = wslPanel.h2Calls[0].indexOf("--agent");
    expect(agentFlagIdx).toBeGreaterThan(-1);
    expect(wslPanel.h2Calls[0][agentFlagIdx + 1]).toBe("claude");
    expect(wslPanel.h2Calls[0]).toContain("--on");
    expect(wslPanel.h2Calls[0]).toContain("ubuntu-wsl");

    // 3) Even if user manually types `ubuntu-wsl/claude` in create form, submit normalizes to `claude`.
    wslPanel.panel.openCreateForm(wslPanel.cx);
    wslPanel.panel.formKind = "cli";
    wslPanel.panel.agentInput.set_value("ubuntu-wsl/claude");
    wslPanel.panel.scheduleInput.set_value("manual");
    wslPanel.panel.promptInput.set_value("Run CLI check");
    await wslPanel.panel.submitForm(wslPanel.cx);
    const createCall = wslPanel.h2Calls[1];
    const createAgentIdx = createCall.indexOf("--agent");
    expect(createAgentIdx).toBeGreaterThan(-1);
    expect(createCall[createAgentIdx + 1]).toBe("claude");
  });

  test("sanitizes TUI block-art/ANSI artifacts and supports collapsing and re-expanding run outputs", async () => {
    const dirtyOutput = [
      "# Task Run: #1 Daily Check (r1111111)",
      "",
      "---",
      "",
      "╭──────────────────────────────────╮",
      "│ \x1b[32m▐▛███▜▌\x1b[0m   Claude Code v2.1       │",
      "│ ▝▜█████▛▘  Opus 4.7               │",
      "│   ▘▘ ▝▝    /repo                  │",
      "╰──────────────────────────────────╯",
      "████████████░░",
      "⠋ Thinking\r✅ All checks passed\uFFFD\uE0B0",
      "■ Item 1",
    ].join("\n");

    const cleanedOut = sanitizeCronOutputText(dirtyOutput);
    expect(cleanedOut).toContain("# Task Run: #1 Daily Check (r1111111)");
    expect(cleanedOut).toContain("Claude Code v2.1");
    expect(cleanedOut).toContain("✅ All checks passed");
    expect(cleanedOut).toContain("Item 1");
    expect(cleanedOut).not.toMatch(/[\u2580-\u259F\u2800-\u28FF\uFFFD\uE000-\uF8FF\x1b■]/);
    expect(cleanedOut).not.toContain("╭");

    const cleanedPreview = sanitizeCronPreviewText("\x1b[31m▐▛███▜▌ ▝▜█████▛▘ ╭───╮ ⠋\x1b[0m All checks passed");
    expect(cleanedPreview).toBe("All checks passed");

    const { panel, cx } = await loadCronPanel({
      lang: "zh-CN",
      h2Handler: async (args) => {
        if (args[1] === "runs") {
          return {
            code: 0,
            stdout: JSON.stringify({
              runs: [
                {
                  run_id: "r1111111",
                  job_id: "c1",
                  status: "completed",
                  trigger: "manual",
                  started_at: "2026-12-03T10:00:00+08:00",
                  output_path: "/tmp/r1111111.md",
                  output_preview: "▐▛███▜▌ ▝▜█████▛▘ Build succeeded",
                },
                {
                  run_id: "r2222222",
                  job_id: "c1",
                  status: "completed",
                  trigger: "scheduled",
                  started_at: "2026-12-02T10:00:00+08:00",
                  output_path: "/tmp/r2222222.md",
                  output_preview: "Previous run ok",
                },
              ],
              trashed_count: 0,
            }),
            stderr: "",
          };
        }
        if (args[1] === "output") {
          return { code: 0, stdout: JSON.stringify({ content: dirtyOutput }), stderr: "" };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    });

    // 1) Initial fetch keeps run outputs collapsed by default (does not force-expand).
    panel.selectedJobId = "c1";
    await panel.fetchRunsData(true);
    expect(panel.runs.length).toBe(2);
    expect(panel.runOutputCollapsed).toBe(true);
    expect(panel.selectedRunId).toBeNull();
    const initialTree = panel.render(cx);
    expect(findById(initialTree, "cron-output-viewer")).toBeNull();
    // Run preview is sanitized (no block characters).
    const initialTexts = collectTexts(initialTree);
    expect(initialTexts).toContain("Build succeeded");
    expect(initialTexts.some((t) => /[\u2580-\u259F]/.test(t))).toBe(false);

    // 2) Clicking a run row expands its output inline using TextView.markdown with sanitized content.
    findById(initialTree, "cron-run-row-r1111111").calls.on_click[0]({}, cx);
    expect(panel.selectedRunId).toBe("r1111111");
    expect(panel.runOutputCollapsed).toBe(false);
    await panel.fetchOutputData("r1111111");
    const expandedTree = panel.render(cx);
    expect(findById(expandedTree, "cron-output-viewer")).not.toBeNull();
    expect(findById(expandedTree, "cron-output-collapse")).not.toBeNull();
    const mdNode = findById(expandedTree, "cron-output-md-r1111111");
    expect(mdNode).not.toBeNull();
    expect(mdNode.props.markdown).toContain("✅ All checks passed");
    expect(mdNode.props.markdown).not.toMatch(/[\u2580-\u259F\x1b]/);

    // 3) Clicking the Collapse button hides the output viewer and stays collapsed across subsequent polls.
    findById(expandedTree, "cron-output-collapse").calls.on_click[0]({}, cx);
    expect(panel.runOutputCollapsed).toBe(true);
    expect(panel.selectedRunId).toBeNull();
    expect(panel.outputContent).toBe("");
    await panel.fetchRunsData(true);
    expect(panel.runOutputCollapsed).toBe(true);
    expect(panel.selectedRunId).toBeNull();
    expect(findById(panel.render(cx), "cron-output-viewer")).toBeNull();

    // 4) Expanding via row click and clicking the same row again toggles back to collapsed.
    const collapsedTree = panel.render(cx);
    findById(collapsedTree, "cron-run-row-r1111111").calls.on_click[0]({}, cx);
    expect(panel.selectedRunId).toBe("r1111111");
    expect(panel.runOutputCollapsed).toBe(false);
    const reExpandedTree = panel.render(cx);
    expect(findById(reExpandedTree, "cron-output-viewer")).not.toBeNull();
    findById(reExpandedTree, "cron-run-row-r1111111").calls.on_click[0]({}, cx);
    expect(panel.runOutputCollapsed).toBe(true);
    expect(panel.selectedRunId).toBeNull();
    expect(findById(panel.render(cx), "cron-output-viewer")).toBeNull();
  });
});
