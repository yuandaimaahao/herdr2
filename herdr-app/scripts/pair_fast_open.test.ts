import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, findById, textOf } from "./test_harness.ts";

const pairDialogSource = (await readFile(new URL("../defaults/mods/pair/main.js", import.meta.url), "utf8"))
  .replace(/^(?:import|export\s+\{)[\s\S]*?from\s+"[^"]+";\n/gm, "")
  .replace(/^export\s+default\s+/gm, "");

test("PairDialog is immediately interactive on frame 1, never blocks bind on slow worktrees/probe, and preserves user edits", async () => {
  let resolveWorktrees!: (v: unknown) => void;
  let resolveProbe!: (v: unknown) => void;
  const bindCalls: string[][] = [];
  const dialogGlobals = {
    taskUi: {
      install(d: any, s: any) { d.bound = Boolean(s?.bound); d.binding = s?.binding ?? null; d.manualCliMain = Boolean(s?.manualCliMain); },
      worker: () => ({ label: "Pair 空闲", color: "#22c55e" }),
      latest: () => null,
      render: () => null,
      unavailable: () => false,
      awaitingFirstDispatch: () => false,
      refresh: async () => {},
      unbind: async () => {},
    },
    manualPairHint: () => "",
    isPairMainCapable: () => true,
    resolvePairUiState: () => ({ targetMain: "t10" }),
    renderRollbackPreview: () => null,
    buildSubBindArgs: (d: any) => ["--kind", "cli", "--agent", d.agent],
    renderSubConfigFields: () => element(),
    renderWorktreeAlerts: () => null,
    renderTimelineSection: () => null,
    resetReplyDraftForRefresh() {},
    div: element, v_flex: element, h_flex: element,
    InputState: { new: (o: any) => ({ on() {}, value: () => o?.value ?? "", set_value() {} }) },
    spaces: () => [],
    terminals: () => [{ address: "t10", name: "Claude", cwd: "/repo/app", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: async (args: string[]) => {
      if (args[0] === "pair" && args[1] === "status") {
        return { code: 0, stdout: JSON.stringify({ bound: false, binding: null, suggestedDefault: { agent: "codex" } }) };
      }
      if (args[0] === "pair" && args[1] === "config") {
        return { code: 0, stdout: JSON.stringify({ autoBindNewSessions: true, defaultSub: { agent: "codex" } }) };
      }
      if (args[0] === "pair" && args[1] === "worktrees") {
        return await new Promise((r) => { resolveWorktrees = r; });
      }
      if (args[0] === "drove" && args[1] === "probe") {
        return await new Promise((r) => { resolveProbe = r; });
      }
      if (args[0] === "pair" && args[1] === "bind") {
        bindCalls.push(args);
        return { code: 0, stdout: JSON.stringify({ subAddr: "t11", status: "ready" }) };
      }
      return { code: 0, stdout: "{}" };
    },
    props: () => ({ overlay: "ov-fast", main: "t10" }),
    openOverlay() {}, closeOverlay() {},
    checking: () => false,
    DEFAULT_ACP_ALIAS: {}, normalizeCatalogMap: () => ({}), extractLiveAcpCatalog: () => ({}),
    mergeAgentCatalogs: (a: any, b: any) => ({ ...(a || {}), ...(b || {}) }), needsCatalogFullProbe: () => false,
    resolvePairModelCapabilities: () => ({ efforts: [], disableEffort: false, disableFast: false }),
    clampReviewRounds: () => 2, pickHeterogeneousReviewerAgent: () => "claude",
    buildReviewerBindArgs: () => [], hydrateReviewerState: () => ({}),
    modelDropdown: () => element(), renderUsageRow: () => null, renderHistorySection: () => null,
    renderReviewerConfigCard: () => null, normalizeCliPreset: (a: string) => a,
    theme: () => ({ popover: "#101010", foreground: "#fff", muted: "#888", dim: "#777", border: "#444", raised: "#1a1a1a", hover: "#222", accent: "#3b82f6" }),
    settings: () => ({ language: "zh-CN" }),
    notify() {},
    appWindow: () => ({ platform: "linux", width: 1200, height: 900 }),
  };
  const PairDialog = new Function("View", ...Object.keys(dialogGlobals), `${pairDialogSource}; return PairDialog;`)(
    class {}, ...Object.values(dialogGlobals),
  );
  const spawned: Array<() => Promise<void>> = [];
  const cx = { focus_handle: () => ({ focus() {} }), spawn(fn: any) { spawned.push(() => fn(cx)); }, notify() {} };
  const dialog = new PairDialog();
  dialog.init({ overlay: "ov-fast", main: "t10" }, cx);

  // Frame 1 immediately renders "绑定 Pair" rather than "正在检查 Pair…".
  const frame1 = dialog.render(cx).node;
  expect(textOf(findById(frame1, "pair-act-bind"))).toBe("绑定 Pair");

  // Start refresh in background; worktrees & drove probe remain unresolved.
  const refreshDone = spawned[0]();
  // User immediately switches agent to claude and clicks Bind without waiting for worktrees/probe.
  dialog.selectAgent("claude");
  await dialog.doBind(cx, "bind");
  expect(bindCalls).toHaveLength(1);
  expect(bindCalls[0]).toContain("claude");

  // Late worktrees/probe settle cleanly without clobbering the user's choice.
  resolveWorktrees({ code: 0, stdout: "{}" });
  resolveProbe({ code: 0, stdout: "{}" });
  await refreshDone;
  expect(dialog.agent).toBe("claude");
});
