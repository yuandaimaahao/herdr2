// Pair Reviewer UI tests: reviewer_ui.js pure helpers (hydration, CLI args, badges, status meta),
// pair_helpers.js (classification, badges, pending-row synthesis), agents sidebar tree rows,
// supportsPairMain exclusion across mods, and /pair slash-command reviewer flags.

import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { resolveSemanticLabel, resolveSubAgentLabel, buildHoverTooltip, buildLocalFallbackBriefing, mergeBriefingSnapshots, summarizeBriefingButtonState, isAutoCustomName, isTellingTitle } from "../defaults/mods/agents/briefing_model.js";
import { buildGroupedSpaceTree, worktreeMetaForAgent, buildWorktreeMergeOverlaySpec, buildWorktreeCloseOverlaySpec, buildWorktreeRemoveOverlaySpec, buildWorktreeBatchMergeOverlaySpec, formatWorktreeMergeStatus, summarizeGroupWorktreeMerge } from "../defaults/mods/agents/worktree_tree.js";
import { DEFAULT_ACP_ALIAS, filterCatalogModels, normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe } from "../defaults/shared/agent_catalog.js";

// pair/main.js imports these from @herdr/shared/agent_catalog.js (stripped by the harness),
// so they must be injected as globals alongside `checking` from herdr.
const agentCatalogGlobals: Record<string, unknown> = {
  DEFAULT_ACP_ALIAS, filterCatalogModels, normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe,
  checking: () => false,
};
import { parsePairSlashCommand, supportsPairMain as supportsPairMainPeek } from "../defaults/mods/peek/acp_model.js";
import { element, findById, textOf, loadStrippedMod, loadSpaceHeaders } from "./test_harness.ts";

const loadStripped = loadStrippedMod;

// ---------------------------------------------------------------------------
// model_picker.js + reviewer_ui.js (imports `settings` from herdr -> strip harness)
// ---------------------------------------------------------------------------

const modelPicker = await loadStripped(
  "../defaults/shared/model_picker.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "filterCatalogModels"],
  [element, element, element, element, { new: () => element() }, filterCatalogModels],
  ["formatModelCountBadge", "renderModelDropdownPanel"],
) as any;

const reviewerUi = await loadStripped(
  "../defaults/mods/pair/reviewer_ui.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "settings", "DEFAULT_ACP_ALIAS", "filterCatalogModels", "formatModelCountBadge", "renderModelDropdownPanel"],
  [element, element, element, element, { new: () => element() }, () => ({ language: "en" }), DEFAULT_ACP_ALIAS, filterCatalogModels, modelPicker.formatModelCountBadge, modelPicker.renderModelDropdownPanel],
  [
    "ACP_PRESETS", "CLI_PRESETS", "EFFORT_LABELS",
    "statusMeta", "formatCompactTokens", "clampReviewRounds", "hydrateReviewerState", "pickHeterogeneousReviewerAgent",
    "buildReviewerBindArgs", "reviewBadgeInfo", "resolvePairModelCapabilities", "modelHasEmbeddedEffort", "modelHasEmbeddedFast",
    "modelDropdown", "renderUsageRow", "renderHistorySection", "renderReviewerConfigCard",
  ],
) as any;

const taskGlobals = {
  div: element,
  v_flex: element,
  h_flex: element,
  Input: { new: () => element() },
  settings: () => ({ language: "en" }),
  statusMeta: reviewerUi.statusMeta,
  ACP_PRESETS: reviewerUi.ACP_PRESETS,
  CLI_PRESETS: reviewerUi.CLI_PRESETS,
  EFFORT_LABELS: reviewerUi.EFFORT_LABELS,
};
Object.assign(reviewerUi,
  await loadStripped("../defaults/mods/pair/task_ui.js", Object.keys(taskGlobals), Object.values(taskGlobals), ["taskUi"]),
  await loadStripped("../defaults/mods/pair/rollback_ui.js", Object.keys(taskGlobals), Object.values(taskGlobals), ["renderRollbackPreview"]),
  await loadStripped("../defaults/mods/pair/form_ui.js", Object.keys(taskGlobals), Object.values(taskGlobals), ["buildSubBindArgs", "renderSubConfigFields", "renderEffortAndFastRow"]),
  await loadStripped("../defaults/mods/pair/worktrees_ui.js", [...Object.keys(taskGlobals), "clipboard"], [...Object.values(taskGlobals), { write() {} }], ["renderWorktreeAlerts"]),
  await loadStripped("../defaults/mods/pair/timeline_ui.js", [...Object.keys(taskGlobals), "reviewBadgeInfo", "formatCompactTokens"], [...Object.values(taskGlobals), reviewerUi.reviewBadgeInfo, reviewerUi.formatCompactTokens], ["renderTimelineSection", "resetReplyDraftForRefresh"]),
);

test("statusMeta covers reviewer lifecycle statuses with dedicated colors", () => {
  expect(reviewerUi.statusMeta("dispatching").color).toBe("#3b82f6");
  const reviewing = reviewerUi.statusMeta("reviewing");
  expect(reviewing.label).toBe("Reviewing…");
  expect(reviewing.color).toBe("#06b6d4");
  const rework = reviewerUi.statusMeta("changes_requested");
  expect(rework.label).toBe("Needs rework");
  expect(rework.color).toBe("#f59e0b");
  expect(reviewerUi.statusMeta("ready").label).toBe("Ready");
});

test("formatCompactTokens renders compact token counts", () => {
  expect(reviewerUi.formatCompactTokens(0)).toBe("0");
  expect(reviewerUi.formatCompactTokens(940)).toBe("940");
  expect(reviewerUi.formatCompactTokens(4200)).toBe("4.2k");
  expect(reviewerUi.formatCompactTokens(2_400_000)).toBe("2.40M");
});

test("clampReviewRounds keeps rounds within 1..=5 (0/unset -> default 2)", () => {
  expect(reviewerUi.clampReviewRounds(2)).toBe(2);
  expect(reviewerUi.clampReviewRounds(0)).toBe(2);
  expect(reviewerUi.clampReviewRounds(9)).toBe(5);
  expect(reviewerUi.clampReviewRounds(null)).toBe(2);
});

test("hydrateReviewerState is off by default and hydrates from spec.reviewer", () => {
  const off = reviewerUi.hydrateReviewerState(null, {});
  expect(off.reviewerEnabled).toBe(false);
  expect(off.reviewerMaxRounds).toBe(2);

  const on = reviewerUi.hydrateReviewerState({ reviewer: { enabled: true, agent: "claude", kind: "cli", model: "sonnet", effort: "high", fast: true, maxRounds: 9 } }, {});
  expect(on.reviewerEnabled).toBe(true);
  expect(on.reviewerKind).toBe("cli");
  expect(on.reviewerAgent).toBe("claude");
  expect(on.reviewerModel).toBe("sonnet");
  expect(on.reviewerEffort).toBe("high");
  expect(on.reviewerFast).toBe(true);
  expect(on.reviewerMaxRounds).toBe(5); // clamped

  // A reviewer object without `enabled` counts as enabled (core semantics).
  const implicit = reviewerUi.hydrateReviewerState({ reviewer: { agent: "codex", maxRounds: 3 } }, {});
  expect(implicit.reviewerEnabled).toBe(true);
  expect(implicit.reviewerMaxRounds).toBe(3);

  // Disabled state keeps prior selection so re-enabling feels sticky.
  const sticky = reviewerUi.hydrateReviewerState(null, { reviewerKind: "cli", reviewerAgent: "gemini", reviewerMaxRounds: 4 });
  expect(sticky.reviewerEnabled).toBe(false);
  expect(sticky.reviewerKind).toBe("cli");
  expect(sticky.reviewerAgent).toBe("gemini");
  expect(sticky.reviewerMaxRounds).toBe(2);
});

test("pickHeterogeneousReviewerAgent prefers a cross-vendor reviewer", () => {
  expect(reviewerUi.pickHeterogeneousReviewerAgent("codex", "")).toBe("claude");
  expect(reviewerUi.pickHeterogeneousReviewerAgent("claude", "")).toBe("codex");
  expect(reviewerUi.pickHeterogeneousReviewerAgent("codex", "codex")).toBe("claude");
  expect(reviewerUi.pickHeterogeneousReviewerAgent("codex", "gemini")).toBe("gemini");
});

test("buildReviewerBindArgs emits --no-reviewer when disabled and full flags when enabled", () => {
  expect(reviewerUi.buildReviewerBindArgs({ reviewerEnabled: false }, {}, "")).toEqual(["--no-reviewer"]);

  const base = reviewerUi.buildReviewerBindArgs({
    reviewerEnabled: true, reviewerKind: "acp", reviewerAgent: "claude", reviewerModel: "", reviewerEffort: "", reviewerFast: false, reviewerMaxRounds: 2,
  }, {}, "");
  expect(base).toEqual(["--reviewer", "claude", "--reviewer-kind", "acp", "--review-rounds", "2"]);

  const full = reviewerUi.buildReviewerBindArgs({
    reviewerEnabled: true, reviewerKind: "cli", reviewerAgent: "codex", reviewerModel: "gpt-5.3", reviewerEffort: "high", reviewerFast: false, reviewerMaxRounds: 3,
  }, { codex: { defaultModel: "", models: [], efforts: ["low", "medium", "high"] } }, "--strict --deep");
  expect(full).toEqual([
    "--reviewer", "codex", "--reviewer-kind", "cli", "--review-rounds", "3",
    "--reviewer-model", "gpt-5.3", "--reviewer-effort", "high",
    "--reviewer-arg", "--strict", "--reviewer-arg", "--deep",
  ]);

  // CLI reviewer without custom args clears previous argv; fast stays ACP-only (like the sub-agent dialog).
  const cleared = reviewerUi.buildReviewerBindArgs({
    reviewerEnabled: true, reviewerKind: "cli", reviewerAgent: "codex", reviewerModel: "", reviewerEffort: "", reviewerFast: true, reviewerMaxRounds: 2,
  }, {}, "");
  expect(cleared).toEqual(["--reviewer", "codex", "--reviewer-kind", "cli", "--review-rounds", "2", "--clear-reviewer-args"]);

  // Non-codex reviewer never emits --reviewer-fast (capability disabled).
  const noFast = reviewerUi.buildReviewerBindArgs({
    reviewerEnabled: true, reviewerKind: "acp", reviewerAgent: "claude", reviewerModel: "", reviewerEffort: "", reviewerFast: true, reviewerMaxRounds: 2,
  }, {}, "");
  expect(noFast).toEqual(["--reviewer", "claude", "--reviewer-kind", "acp", "--review-rounds", "2"]);
});

test("reviewBadgeInfo maps verdicts to compact round badges", () => {
  expect(reviewerUi.reviewBadgeInfo(null)).toBeNull();
  expect(reviewerUi.reviewBadgeInfo({ verdict: "approved", round: 1, maxRounds: 2 })).toEqual({ text: "✓ R1/2", color: "#22c55e" });
  expect(reviewerUi.reviewBadgeInfo({ verdict: "changes_requested", round: 1, maxRounds: 2 })).toEqual({ text: "⚠ R1/2", color: "#f59e0b" });
  expect(reviewerUi.reviewBadgeInfo({ verdict: "changes_requested", round: 2, maxRounds: 2, handoffToMain: true })).toEqual({ text: "⚡ R2/2→Main", color: "#ef4444" });
  expect(reviewerUi.reviewBadgeInfo({ verdict: "error", round: 1, maxRounds: 2 })).toEqual({ text: "! R1/2", color: "#94a3b8" });
});

test("resolvePairModelCapabilities still gates effort/fast after relocation", () => {
  const agy = reviewerUi.resolvePairModelCapabilities("agy", "", {});
  expect(agy.disableEffort).toBe(true);
  const codex = reviewerUi.resolvePairModelCapabilities("codex", "", {});
  expect(codex.disableFast).toBe(false);
  const claude = reviewerUi.resolvePairModelCapabilities("claude", "", {});
  expect(claude.disableFast).toBe(true);
  expect(reviewerUi.modelHasEmbeddedEffort("gpt-5.3-codex-high")).toBe(true);
  expect(reviewerUi.modelHasEmbeddedFast("sonnet-fast")).toBe(true);
});

// ---------------------------------------------------------------------------
// pair_helpers.js (imports herdr -> strip harness with recorders)
// ---------------------------------------------------------------------------

const pairCalls: unknown[][] = [];
const overlays: unknown[][] = [];
let nextPairH2Result: { code: number; stdout: string; stderr?: string } = { code: 0, stdout: "" };
const pairHelpers = await loadStripped(
  "../defaults/mods/agents/pair_helpers.js",
  ["run", "h2", "exec", "notify", "openOverlay", "settings"],
  [
    (...args: unknown[]) => { pairCalls.push(["run", ...args]); return Promise.resolve({ code: 0, stdout: "" }); },
    (...args: unknown[]) => { pairCalls.push(["h2", ...args]); return Promise.resolve(nextPairH2Result); },
    undefined,
    (...args: unknown[]) => { pairCalls.push(["notify", ...args]); },
    (...args: unknown[]) => { overlays.push(args[0]); },
    () => ({ language: "en" }),
  ],
  ["qualifyPeerAddr", "isPairChild", "lineageBadgeInfo", "synthesizePairPendingKids", "openPairDialogFor", "launchPendingPairSub", "launchPendingPairReviewer"],
) as any;

test("isPairChild classifies sub and reviewer roles only", () => {
  expect(pairHelpers.isPairChild({ labels: { "pair.role": "sub" } })).toBe(true);
  expect(pairHelpers.isPairChild({ labels: { "pair.role": "reviewer" } })).toBe(true);
  expect(pairHelpers.isPairChild({ labels: {} })).toBe(false);
  expect(pairHelpers.isPairChild({ labels: { "pair.role": "other" } })).toBe(false);
});

test("lineageBadgeInfo renders a dedicated cyan reviewer badge", () => {
  const badge = pairHelpers.lineageBadgeInfo({ labels: { "pair.role": "reviewer" } });
  expect(badge).toEqual({ label: "Review", color: "#06b6d4", bg: "#06b6d422", border: "#06b6d455" });
  expect(pairHelpers.lineageBadgeInfo({ labels: { "pair.role": "sub" } }).label).toBe("Pair");
  expect(pairHelpers.lineageBadgeInfo({ lineage: { kind: "fork" } }).label).toBe("Fork");
  expect(pairHelpers.lineageBadgeInfo({ labels: {} })).toBeNull();
});

test("synthesizePairPendingKids emits sub and reviewer pending rows only when not live", () => {
  const claude = { key: "claude", name: "Claude Code", agent: true };
  const codex = { key: "codex", name: "Codex", agent: true };
  const mainRec = {
    address: "t10",
    state: "live",
    program: claude,
    labels: {
      "pair.agent": "codex",
      "pair.model": "gpt-5.3-codex",
      "pair.status": "ready",
      "pair.reviewer.agent": "claude",
      "pair.reviewer.kind": "acp",
      "pair.reviewer.model": "sonnet",
    },
  };

  // No live pair children: both pending rows appear.
  const both = pairHelpers.synthesizePairPendingKids([mainRec], "t10", []);
  expect(both.map((r: any) => r.address)).toEqual(["pair-pending:t10", "pair-reviewer-pending:t10"]);
  const [subPending, revPending] = both;
  expect(subPending.labels["pair.role"]).toBe("sub");
  expect(subPending.labels["pair.display"]).toBe("codex · gpt-5.3-codex");
  expect(revPending.labels["pair.role"]).toBe("reviewer");
  expect(revPending.labels["pair.display"]).toBe("claude · sonnet");
  expect(revPending.parent).toBe("t10");

  // Live sub-agent: only the reviewer pending row remains.
  const liveSub = { address: "a15", state: "live", program: codex, labels: { "pair.role": "sub", "pair.main": "t10" } };
  const onlyRev = pairHelpers.synthesizePairPendingKids([mainRec, liveSub], "t10", [liveSub]);
  expect(onlyRev.map((r: any) => r.address)).toEqual(["pair-reviewer-pending:t10"]);

  // Live reviewer: only the sub pending row remains (and none when both are live).
  const liveRev = { address: "a9", state: "live", program: claude, labels: { "pair.role": "reviewer", "pair.main": "t10" } };
  const onlySub = pairHelpers.synthesizePairPendingKids([mainRec, liveSub, liveRev], "t10", [liveSub, liveRev]);
  expect(onlySub).toEqual([]);

  // No reviewer configured: never a reviewer pending row.
  const noRevMain = { ...mainRec, labels: { ...mainRec.labels, "pair.reviewer.agent": "" } };
  const none = pairHelpers.synthesizePairPendingKids([noRevMain], "t10", []);
  expect(none.map((r: any) => r.address)).toEqual(["pair-pending:t10"]);
});

test("openPairDialogFor opens the pair dialog anchored at the row's main session", () => {
  pairHelpers.openPairDialogFor({ labels: { "pair.main": "t10" } });
  expect(overlays).toEqual([{ mod: "pair", kind: "dialog", width: 540, props: { main: "t10" } }]);
});

// ---------------------------------------------------------------------------
// supportsPairMain excludes reviewer records in every copy
// ---------------------------------------------------------------------------

test("supportsPairMain returns false for reviewer records in peek", () => {
  const reviewer = { acp: true, labels: { "pair.role": "reviewer", "pair.main": "a1" } };
  expect(supportsPairMainPeek(reviewer)).toBe(false);
  const sub = { acp: true, labels: { "pair.role": "sub", "pair.main": "a1" } };
  expect(supportsPairMainPeek(sub)).toBe(false);
  const main = { acp: true, labels: { "pair.agent": "codex" } };
  expect(supportsPairMainPeek(main)).toBe(true);
});

test("pane and menu mods exclude reviewer records from supportsPairMain", async () => {
  for (const rel of ["../defaults/mods/pane/main.js", "../defaults/mods/menu/main.js"]) {
    const src = await readFile(new URL(rel, import.meta.url), "utf8");
    expect(src.includes('term?.labels?.["pair.role"] === "reviewer"'), `${rel} reviewer exclusion`).toBe(true);
  }
});

// ---------------------------------------------------------------------------
// /pair slash commands: reviewer flags
// ---------------------------------------------------------------------------

test("parsePairSlashCommand accepts reviewer flags on bind", () => {
  expect(parsePairSlashCommand("/pair codex --reviewer claude --review-rounds 3")).toEqual({
    action: "bind",
    agent: "codex",
    model: "",
    effort: "",
    reviewer: "claude",
    reviewRounds: 3,
  });
  expect(parsePairSlashCommand("/pair bind codex --no-reviewer")).toEqual({
    action: "bind",
    agent: "codex",
    model: "",
    effort: "",
    noReviewer: true,
  });
  expect(parsePairSlashCommand("/pair claude --reviewer=gemini")).toEqual({
    action: "bind",
    agent: "claude",
    model: "",
    effort: "",
    reviewer: "gemini",
  });
  const bad = parsePairSlashCommand("/pair codex --review-rounds 9");
  expect(bad?.action).toBe("invalid");
  const badZero = parsePairSlashCommand("/pair codex --review-rounds 0");
  expect(badZero?.action).toBe("invalid");
});

// ---------------------------------------------------------------------------
// Agents sidebar tree: reviewer rows nest under main, click opens Pair dialog
// ---------------------------------------------------------------------------

const agentsSource = (await readFile(new URL("../defaults/mods/agents/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Agents", "class Agents");

test("agents tree nests live reviewer under main and launches reviewer conversation on left-click of pending row", async () => {
  const claude = { key: "claude", name: "Claude Code", agent: true };
  const codex = { key: "codex", name: "Codex", agent: true };
  const treeOverlays: unknown[][] = [];
  const ran: Array<[string, any]> = [];
  const curAgents = [
    { address: "t10", pane: "p1", tab: "tb1", space: "sp1", space_name: "herdr2", program: claude, title: "Main", status: "idle", seq: 1 },
    { address: "a15", pane: null, tab: null, space: "headless:local", space_name: "headless", acp: true, program: codex, title: "codex", status: "working", seq: 2 },
  ];
  const curTerminals = [
    {
      address: "t10", state: "live", status: "idle", program: claude,
      labels: {
        "herdr.space": "sp1", "herdr.tab": "tb1",
        "pair.agent": "codex", "pair.sub": "a15", "pair.status": "reviewing",
        "pair.reviewer.agent": "claude", "pair.reviewer": "a9",
      },
    },
    { address: "a15", state: "live", status: "working", acp: true, parent: "t10", program: codex, labels: { "pair.role": "sub", "pair.main": "t10", "pair.display": "codex · gpt-5.3-codex" } },
    { address: "a9", state: "live", status: "idle", acp: true, program: claude, labels: { "pair.role": "reviewer", "pair.main": "t10", "pair.display": "claude · sonnet" } },
  ];
  const globals: Record<string, unknown> = {
    resolveSemanticLabel, resolveSubAgentLabel, buildHoverTooltip, buildLocalFallbackBriefing,
    mergeBriefingSnapshots, summarizeBriefingButtonState, isAutoCustomName, isTellingTitle,
    buildGroupedSpaceTree, worktreeMetaForAgent, buildWorktreeMergeOverlaySpec, buildWorktreeCloseOverlaySpec, buildWorktreeRemoveOverlaySpec, buildWorktreeBatchMergeOverlaySpec,
    ...(await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge }, (cmd: string, args: any) => { ran.push([cmd, args]); }, (o: any) => { treeOverlays.push(o); return `ov-${treeOverlays.length}`; })),
    ...pairHelpers,
    checking: () => true,
    agents: () => curAgents,
    terminals: () => curTerminals,
    panes: () => [{ pane: "p1", tab: "tb1", terminal: "t10", program: claude }],
    focused: () => ({ space: "sp1", tab: "tb1", pane: "p1", terminal: "t10" }),
    spaces: () => [{ id: "sp1", name: "herdr2", folder: "/work/herdr2", tabs: [{ id: "tb1", name: "1", named: false }] }],
    machines: () => [{ name: "local", state: "connected" }],
    settings: () => ({ language: "en" }),
    layout: () => ({ id: "sidebar", size: { px: 268 } }),
    shared: () => null,
    setShared() {},
    setAgentOrder() {},
    run: (cmd: string, args: any) => { ran.push([cmd, args]); },
    openOverlay: (o: any) => { treeOverlays.push(o); return `ov-${treeOverlays.length}`; },
    closeOverlay() {},
    notify() {},
    h2: () => Promise.resolve({ code: 0, stdout: "{}" }),
    keys: () => [],
    window: () => ({ platform: "linux" }),
    theme: () => ({ blocked: "#f59e0b", done: "#22c55e", working: "#3b82f6", dim: "#777", muted: "#888", foreground: "#fff", hover: "#222", selected: "#333", raised: "#1a1a1a", border: "#444", chrome: "#111", input: "#555", accent: "#3b82f6", popover: "#101010" }),
    div: element, v_flex: element, h_flex: element, svg: element, image: element,
    Popup: { new: () => element() },
    Input: { new: () => element() },
    InputState: { new: () => ({ on() {}, value: () => "" }) },
  };
  const storage = { getItem: () => null, setItem() {}, removeItem() {} };
  const Agents = new Function("View", "localStorage", "props", "run", ...Object.keys(globals), `${agentsSource}; return Agents;`)(
    class {}, storage, () => ({}), (...args: unknown[]) => { ran.push(args as [string, any]); }, ...Object.values(globals),
  );
  const agents = new Agents();
  agents.init({}, { timer: { every() {} } });
  const cx = { notify() {}, stop_propagation() {}, spawn: (fn: (scx?: any) => unknown) => fn() };
  const tree = agents.render(cx).node;

  // Live reviewer nests under t10, never as a top-level row.
  expect(findById(tree, "ag-a9")).toBeNull();
  const revRow = findById(tree, "sub-a9");
  expect(revRow).toBeTruthy();
  expect(textOf(findById(revRow, "sub-kind-a9"))).toBe("Review");
  expect(textOf(revRow)).toContain("claude · sonnet");

  // Clicking the live reviewer keeps it as a tab (terminal.keep), like any pair child.
  revRow.click({}, cx);
  expect(ran).toContainEqual(["terminal.keep", { terminal: "a9", place: "tab" }]);

  // Main takeover leaves both live conversations accessible through their original rows.
  ran.length = 0;
  const mainLabels = curTerminals[0].labels;
  curTerminals[0].labels = Object.assign({}, mainLabels, { "pair.status": "ready", "pair.takeover": "1" });
  curTerminals[1].status = "idle";
  const takenOver = agents.render(cx).node;
  for (const terminal of ["a15", "a9"]) {
    findById(takenOver, `sub-${terminal}`).click({}, cx);
    expect(ran).toContainEqual(["terminal.keep", { terminal, place: "tab" }]);
  }
  curTerminals[0].labels = mainLabels;

  // Reviewer pending row (no live reviewer): left-click lazily spawns the reviewer and enters its conversation tab,
  // while right-click opens the Pair settings dialog.
  ran.length = 0;
  pairCalls.length = 0;
  overlays.length = 0;
  nextPairH2Result = { code: 0, stdout: JSON.stringify({ reviewerAddr: "a9", reviewerLive: true }) };
  curTerminals.splice(2, 1); // reviewer gone -> pending row
  const tree2 = agents.render(cx).node;
  const pendingRow = findById(tree2, "sub-pair-reviewer-pending:t10");
  expect(pendingRow).toBeTruthy();
  await pendingRow.click({}, cx);
  expect(overlays).toEqual([]);
  expect(pairCalls).toContainEqual(["h2", ["pair", "bind", "--main", "t10", "--lazy", "--spawn-reviewer", "--json"], { timeout: 60000 }]);
  expect(pairCalls).toContainEqual(["run", "terminal.keep", { terminal: "a9", place: "tab" }]);

  pendingRow.mouseDown[1]({}, cx); // right-click still opens Pair settings
  expect(overlays).toEqual([
    { mod: "pair", kind: "dialog", width: 540, props: { main: "t10" } },
  ]);
  expect(ran).toEqual([]);
});

// ---------------------------------------------------------------------------
// PairDialog layout: scrollable body + pinned footer when reviewer is toggled
// ---------------------------------------------------------------------------

const pairDialogSource = (await readFile(new URL("../defaults/mods/pair/main.js", import.meta.url), "utf8"))
  .replace(/^(?:import|export\s+\{)[\s\S]*?from\s+"[^"]+";\n/gm, "")
  .replace(/^export\s+default\s+/gm, "")
  .replace(/^export\s+/gm, "");

test("PairDialog constrains #pair-dialog-scroll height when reviewer is enabled and keeps footer actions pinned", () => {
  let viewportHeight = 900;
  const dialogGlobals: Record<string, unknown> = {
    ...reviewerUi,
    ...agentCatalogGlobals,
    div: element, v_flex: element, h_flex: element,
    Input: { new: () => element() },
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    terminals: () => [{ address: "t10", name: "Main", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: () => Promise.resolve({ code: 0, stdout: "{}" }),
    props: () => ({ overlay: "ov-1", main: "t10" }),
    closeOverlay() {},
    theme: () => ({
      popover: "#101010", foreground: "#fff", muted: "#888", dim: "#777",
      border: "#444", raised: "#1a1a1a", chrome: "#111", hover: "#222", accent: "#3b82f6",
    }),
    settings: () => ({ language: "zh-CN" }),
    notify() {},
    appWindow: () => ({ platform: "linux", width: 1200, height: viewportHeight }),
  };
  const PairDialog = new Function("View", ...Object.keys(dialogGlobals), `${pairDialogSource}; return PairDialog;`)(
    class {}, ...Object.values(dialogGlobals),
  );
  const dialog = new PairDialog();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    spawn() {},
    notify() {},
  };
  dialog.init({ overlay: "ov-1", main: "t10" }, cx);

  // Default state on a tall window STILL gives `#pair-dialog-scroll` an explicit height so `Scrollable`
  // (`size_full`) never collapses the configuration body to 0px inside a fit-content Dialog.
  const collapsed = dialog.render(cx).node;
  const collapsedScroll = findById(collapsed, "pair-dialog-scroll");
  expect(collapsedScroll).toBeTruthy();
  expect(collapsedScroll.height).toBe(580);
  expect(findById(collapsedScroll, "pair-tg-reviewer")).toBeTruthy();
  expect(findById(collapsedScroll, "pair-act-bind")).toBeNull();
  expect(findById(collapsed, "pair-act-bind")).toBeTruthy();

  // Shorter viewport clamps `#pair-dialog-scroll` to `maxBodyH` while keeping footer pinned outside it.
  viewportHeight = 665; // floor(665 * 0.85) - 170 = 395
  findById(collapsedScroll, "pair-tg-reviewer").click({}, cx);
  expect(dialog.reviewerEnabled).toBe(true);

  const expanded = dialog.render(cx).node;
  const expandedScroll = findById(expanded, "pair-dialog-scroll");
  expect(expandedScroll.height).toBe(395);
  expect(findById(expandedScroll, "pair-reviewer-card")).toBeTruthy();
  expect(findById(expandedScroll, "pair-rev-round-4")).toBeTruthy();
  expect(findById(expandedScroll, "pair-act-bind")).toBeNull();
  expect(findById(expanded, "pair-act-bind")).toBeTruthy();
});

test("PairDialog waits for in-flight unbind when opened with awaitUnbind so re-adding matches first-time bind flow", async () => {
  let statusCalls = 0;
  let closedOverlay: string | null = null;
  const h2Calls: string[][] = [];
  const dialogGlobals: Record<string, unknown> = {
    ...reviewerUi,
    ...agentCatalogGlobals,
    div: element, v_flex: element, h_flex: element,
    Input: { new: () => element() },
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    terminals: () => [{ address: "t10", name: "Main", cwd: "/work/herdr2", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: async (args: string[]) => {
      h2Calls.push(args);
      if (args[0] === "pair" && args[1] === "status") {
        statusCalls += 1;
        // First 2 polls still see the old binding while `pair.unbind` finishes on Core; 3rd poll sees clean unbound state.
        if (statusCalls < 3) {
          return {
            code: 0,
            stdout: JSON.stringify({
              bound: true,
              binding: { mainAddr: "t10", subAddr: "a2", subLive: false, spec: { agent: "codex", kind: "acp" } },
            }),
          };
        }
        return { code: 0, stdout: JSON.stringify({ bound: false, binding: null, suggestedDefault: { agent: "codex", kind: "acp" } }) };
      }
      if (args[0] === "pair" && args[1] === "bind") {
        return { code: 0, stdout: JSON.stringify({ mainAddr: "t10", subAddr: "a3", subLive: true, spec: { agent: "codex", kind: "acp" } }) };
      }
      return { code: 0, stdout: "{}" };
    },
    props: () => ({ overlay: "ov-readd", main: "t10", awaitUnbind: true }),
    closeOverlay: (id: string) => { closedOverlay = id; },
    theme: () => ({
      popover: "#101010", foreground: "#fff", muted: "#888", dim: "#777",
      border: "#444", raised: "#1a1a1a", chrome: "#111", hover: "#222", accent: "#3b82f6",
    }),
    settings: () => ({ language: "zh-CN" }),
    notify() {},
    appWindow: () => ({ platform: "linux", width: 1200, height: 900 }),
  };
  const PairDialog = new Function("View", ...Object.keys(dialogGlobals), `${pairDialogSource}; return PairDialog;`)(
    class {}, ...Object.values(dialogGlobals),
  );
  const dialog = new PairDialog();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    spawn() {},
    notify() {},
    sleep: async () => {},
  };
  dialog.init({ overlay: "ov-readd", main: "t10", awaitUnbind: true }, cx);
  await dialog.refresh(cx);

  expect(statusCalls).toBe(3);
  expect(dialog.bound).toBe(false);
  expect(dialog.binding).toBeNull();

  const tree = dialog.render(cx).node;
  expect(findById(tree, "pair-act-unbind")).toBeNull();
  expect(findById(tree, "pair-act-reset")).toBeNull();
  expect(textOf(findById(tree, "pair-act-bind"))).toBe("绑定副手");

  await dialog.doBind(cx, "bind");
  expect(closedOverlay).toBe("ov-readd");
  expect(h2Calls.some((a) => a[0] === "pair" && a[1] === "bind" && a.includes("--main") && a.includes("t10"))).toBe(true);
});

// ---------------------------------------------------------------------------
// PairDialog rollback: preview before action, force needs a second confirmation
// ---------------------------------------------------------------------------

test("PairDialog previews rollback before action, binds to the preview dispatch id, and confirms force twice", async () => {
  const h2Calls: string[][] = [];
  const notices: unknown[][] = [];
  // `code: 1` replies simulate hard RPC failures (with hint) so the error path can be exercised.
  let dryRunReply: Record<string, unknown> = {
    code: 0,
    stdout: JSON.stringify({
      dispatchId: "dp_9", status: "dry_run", restoredFiles: false, surgical: true, mode: "v2-discard-preview", expectedTree: "preview-tree",
      affectedFiles: ["hello.txt"], conflicts: [], warnings: [],
    }),
  };
  let realReply: Record<string, unknown> = {
    code: 0,
    stdout: JSON.stringify({ dispatchId: "dp_9", status: "rolled_back", restoredFiles: true, surgical: true, mode: "patch" }),
  };
  const dialogGlobals: Record<string, unknown> = {
    ...reviewerUi,
    ...agentCatalogGlobals,
    div: element, v_flex: element, h_flex: element,
    Input: { new: () => element() },
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    terminals: () => [{ address: "t10", name: "Main", cwd: "/work/herdr2", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: async (args: string[]) => {
      h2Calls.push(args);
      if (args[1] === "diff") return { code: 0, stdout: JSON.stringify({ patch: "+isolated candidate" }) };
      if (args[0] === "pair" && args[1] === "rollback" && args.includes("--dry-run")) {
        return dryRunReply;
      }
      if (args[0] === "pair" && args[1] === "rollback") {
        return realReply;
      }
      return { code: 0, stdout: "{}" };
    },
    props: () => ({ overlay: "ov-rb", main: "t10" }),
    closeOverlay() {},
    theme: () => ({
      popover: "#101010", foreground: "#fff", muted: "#888", dim: "#777",
      border: "#444", raised: "#1a1a1a", chrome: "#111", hover: "#222", accent: "#3b82f6",
    }),
    settings: () => ({ language: "en" }),
    notify: (n: unknown) => { notices.push(n); },
    appWindow: () => ({ platform: "linux", width: 1200, height: 900 }),
  };
  const PairDialog = new Function("View", ...Object.keys(dialogGlobals), `${pairDialogSource}; return PairDialog;`)(
    class {}, ...Object.values(dialogGlobals),
  );
  const dialog = new PairDialog();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    spawn(fn: (c: unknown) => Promise<void>) { fn(cx); },
    notify() {},
  };
  dialog.init({ overlay: "ov-rb", main: "t10" }, cx);

  // 1. Ordinary clean preview: the dry-run runs, the files render with Confirm / Dismiss, and
  //    NOTHING is executed automatically (no fall-through).
  await dialog.doRollbackDispatch(cx, null, false);
  const previewCall = h2Calls.find((a) => a[1] === "rollback" && a.includes("--dry-run"));
  expect(previewCall?.slice(0, 5)).toEqual(["pair", "rollback", "--main", "t10", "--dry-run"]);
  expect(h2Calls.filter((a) => a[1] === "rollback" && !a.includes("--dry-run"))).toHaveLength(0);
  expect(dialog.rollbackPreview?.dispatchId).toBe("dp_9");
  expect(dialog.rollbackPreview?.affectedFiles).toEqual(["hello.txt"]);
  const previewTree = dialog.render(cx).node;
  expect(findById(previewTree, "pair-rollback-preview")).toBeTruthy();
  expect(findById(previewTree, "pair-act-rb-confirm")).toBeTruthy();
  expect(findById(previewTree, "pair-act-rb-cancel")).toBeTruthy();
  expect(findById(previewTree, "pair-act-rb-force")).toBeNull();
  expect(textOf(findById(previewTree, "pair-rollback-preview"))).toContain("hello.txt");

  // Confirming executes exactly once, bound to the preview's dispatch id (never bare "latest").
  h2Calls.length = 0;
  await dialog.executeRollback(cx, dialog.rollbackPreview?.dispatchId ?? null, false);
  const realCalls = h2Calls.filter((a) => a[1] === "rollback");
  expect(realCalls).toHaveLength(1);
  expect(realCalls[0][realCalls[0].indexOf("--expected-tree") + 1]).toBe("preview-tree");
  expect(realCalls[0]).toContain("--dispatch-id");
  expect(realCalls[0][realCalls[0].indexOf("--dispatch-id") + 1]).toBe("dp_9");
  expect(dialog.rollbackPreview).toBeNull();
  expect(notices.length).toBe(1);

  // 2. Force rollback: the preview runs with --force but NOTHING is executed until the
  //    explicit second confirmation.
  h2Calls.length = 0;
  dryRunReply = {
    code: 0,
    stdout: JSON.stringify({
      dispatchId: "dp_9", status: "dry_run", restoredFiles: false, surgical: false, mode: "force",
      affectedFiles: ["hello.txt", "user.txt"], conflicts: [],
      warnings: ["force rollback restores the FULL pre-dispatch snapshot"],
    }),
  };
  await dialog.doRollbackDispatch(cx, null, true);
  expect(h2Calls.filter((a) => a[1] === "rollback" && !a.includes("--dry-run"))).toHaveLength(0);
  expect(dialog.rollbackForceConfirmId).toBe("dp_9");
  expect(dialog.rollbackPreview?.mode).toBe("force");
  const forceTree = dialog.render(cx).node;
  expect(findById(forceTree, "pair-act-rb-confirm")).toBeTruthy();
  expect(findById(forceTree, "pair-act-rb-force")).toBeNull();
  expect(findById(forceTree, "pair-act-rb-cancel")).toBeTruthy();

  h2Calls.length = 0;
  await dialog.executeRollback(cx, dialog.rollbackPreview?.dispatchId ?? null, true);
  const forceCalls = h2Calls.filter((a) => a[1] === "rollback");
  expect(forceCalls).toHaveLength(1);
  expect(forceCalls[0]).toContain("--force");
  expect(forceCalls[0]).toContain("--dispatch-id");
  expect(dialog.rollbackForceConfirmId).toBeNull();
  expect(dialog.rollbackPreview).toBeNull();

  // 3. Conflict preview: Force & Dismiss render bound to the preview dispatch id (even though
  //    the rollback targeted "latest"), and nothing executes on its own.
  h2Calls.length = 0;
  dryRunReply = {
    code: 0,
    stdout: JSON.stringify({
      dispatchId: "dp_9", status: "dry_run", restoredFiles: false, surgical: true, mode: "patch",
      affectedFiles: ["hello.txt"], conflicts: ["workspace has uncommitted changes that conflict"], warnings: [],
    }),
  };
  await dialog.doRollbackDispatch(cx, null, false);
  expect(h2Calls.filter((a) => a[1] === "rollback" && !a.includes("--dry-run"))).toHaveLength(0);
  expect(String(dialog.error)).toContain("conflicts");
  expect(dialog.rollbackConflictId).toBe("dp_9");
  expect(dialog.rollbackPreview?.dispatchId).toBe("dp_9");
  const conflictTree = dialog.render(cx).node;
  expect(findById(conflictTree, "pair-act-rb-force")).toBeTruthy();
  expect(findById(conflictTree, "pair-act-rb-cancel")).toBeTruthy();
  expect(findById(conflictTree, "pair-act-rb-confirm")).toBeNull();

  dryRunReply = {
    code: 0,
    stdout: JSON.stringify({ dispatchId: "dp_9", status: "dry_run", mode: "v2-manual-preview", conflicts: ["manual reversal required"] }),
  };
  await dialog.doRollbackDispatch(cx, null, false);
  const manualTree = dialog.render(cx).node;
  expect(findById(manualTree, "pair-act-rb-force")).toBeNull();
  expect(findById(manualTree, "pair-act-rb-confirm")).toBeNull();
  expect(dialog.rollbackConflictId).toBeNull();

  dryRunReply = {
    code: 0,
    stdout: JSON.stringify({ dispatchId: "dp_9", mode: "v2-discard-preview", affectedFiles: ["old"] }),
  };
  await dialog.doRollbackDispatch(cx, null, false);
  expect(dialog.rollbackPreview).toBeNull();
  expect(dialog.error).toContain("Update Core");

  // 4. Hard RPC failure with a `--force` hint: the hint is surfaced and the force path opens.
  h2Calls.length = 0;
  dryRunReply = {
    code: 5,
    stdout: JSON.stringify({
      error: {
        kind: "unavailable",
        message: "dispatch dp_9 has no intact sub-authored `.patch` file",
        hint: "re-dispatch the change, or pass `--force` to restore the full pre-dispatch snapshot",
      },
    }),
  };
  await dialog.doRollbackDispatch(cx, null, false);
  expect(h2Calls.filter((a) => a[1] === "rollback" && !a.includes("--dry-run"))).toHaveLength(0);
  expect(String(dialog.error)).toContain("no intact sub-authored");
  expect(String(dialog.rollbackErrorHint)).toContain("--force");
  expect(dialog.rollbackConflictId).toBe("__latest__");

  // 5. External-only refusal (no `--force` anywhere): stays final, no force path offered.
  h2Calls.length = 0;
  dryRunReply = {
    code: 5,
    stdout: "",
    stderr: '{"error":{"kind":"unavailable","message":"dispatch dp_9 modified external/remote repositories outside the main workspace Git repo","hint":"revert directly in the touched repos"}}',
  };
  await dialog.doRollbackDispatch(cx, null, false);
  expect(dialog.error).toBe("dispatch dp_9 modified external/remote repositories outside the main workspace Git repo\nrevert directly in the touched repos");
  expect(String(dialog.rollbackErrorHint)).toContain("revert directly");
  expect(dialog.rollbackConflictId).toBeNull();

  const rec = { id: "dp_reviewed", status: "pending", candidate: { commit: "abc", targetBranch: "feature" } };
  dialog.binding = { history: [rec], activeTask: { taskId: rec.id, dispatchId: rec.id, round: 1, phase: "pending", nextActions: ["merge", "merged", "reject"] } };
  await dialog.toggleHistoryExpand(cx, rec);
  const awaiting = dialog.render(cx).node;
  expect(textOf(awaiting)).toContain("+isolated candidate");
  for (const id of ["pair-merge", "pair-merged", "pair-reject", "pair-manual-sha"]) {
    expect(findById(awaiting, id)).toBeTruthy();
  }
  h2Calls.length = 0;
  await findById(awaiting, "pair-merge").click({}, cx);
  expect(h2Calls[0]).toEqual(["pair", "merge", "--main", "t10", "--dispatch-id", rec.id, "--candidate", "abc", "--json"]);
  expect(h2Calls[1]).toEqual(["pair", "status", "--main", "t10", "--json"]);
  dialog.machine = "remote";
  h2Calls.length = 0;
  dryRunReply = { code: 0, stdout: JSON.stringify({ dispatchId: "different", status: "dry_run", mode: "patch" }) };
  await dialog.doRollbackDispatch(cx, rec.id);
  expect(h2Calls[0]).toEqual(["pair", "rollback", "--main", "t10", "--dry-run", "--dispatch-id", rec.id, "--on", "remote", "--json"]);
  expect(dialog.rollbackPreview).toBeNull();
  expect(dialog.error).toContain("does not match");
  dialog.machine = null;
  for (const mode of ["v2-discard-preview", "v2-revert-preview"]) {
    dryRunReply = { code: 0, stdout: JSON.stringify({ dispatchId: rec.id, status: "dry_run", mode, conflicts: ["busy"] }) };
    await dialog.doRollbackDispatch(cx, rec.id, false);
    const preview = dialog.render(cx).node;
    expect(findById(preview, "pair-act-rb-force")).toBeNull();
    expect(findById(preview, "pair-act-rb-confirm")).toBeNull();
  }

  // 6. Preview without a dispatch id is refused outright: no preview, no buttons.
  h2Calls.length = 0;
  dryRunReply = { code: 0, stdout: JSON.stringify({ status: "dry_run", mode: "patch", affectedFiles: [], conflicts: [] }) };
  await dialog.doRollbackDispatch(cx, null, false);
  expect(String(dialog.error)).toContain("no dispatch id");
  expect(dialog.rollbackPreview).toBeNull();
  const invalidTree = dialog.render(cx).node;
  expect(findById(invalidTree, "pair-rollback-preview")).toBeNull();
  expect(findById(invalidTree, "pair-act-rb-confirm")).toBeNull();
  expect(findById(invalidTree, "pair-act-rb-force")).toBeNull();
});

test("PairDialog exposes full cursor/grok model catalog, filters live, and runs background refresh non-blocking", async () => {

  let filterVal = "";
  let spawnedBg: Array<() => Promise<void>> = [];
  const grokModels = [
    "ergou-grok-4.6",
    "magpie/cursor/grok-4.7@500k",
    "magpie/ergou/claude-sonnet-5-5",
    "magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017",
  ];
  const cursorModels = [
    "magpie/cursor/grok-4.7@500k",
    "magpie/ergou/claude-opus-5-5",
    "auto",
  ];
  const h2Calls: string[][] = [];
  const dialogGlobals: Record<string, unknown> = {
    ...reviewerUi,
    ...agentCatalogGlobals,
    div: element, v_flex: element, h_flex: element,
    Input: { new: () => element() },
    InputState: {
      new: () => ({
        on() {},
        value: () => filterVal,
        set_value(v: string) { filterVal = v; },
      }),
    },
    terminals: () => [{ address: "t10", name: "Main", cwd: "/work/herdr2", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: async (args: string[]) => {
      h2Calls.push(args);
      if (args[0] === "pair" && args[1] === "status") {
        return { code: 0, stdout: JSON.stringify({ bound: false, main: "t10" }) };
      }
      if (args[0] === "pair" && args[1] === "config") {
        return { code: 0, stdout: JSON.stringify({}) };
      }
      if (args[0] === "drove" && args[1] === "probe" && !args.includes("--refresh")) {
        // Simulate stale pre-fix cache with polluted tokens on cursor.
        return {
          code: 0,
          stdout: JSON.stringify({
            fullProbe: true,
            agents: [
              { id: "cursor", installed: true, models: ["ergou-grok-4.6", "Model", "Default", "*"], defaultModel: "ergou-grok-4.6" },
              { id: "grok", installed: true, models: ["ergou-grok-4.6"], defaultModel: "ergou-grok-4.6" },
            ],
          }),
        };
      }
      if (args[0] === "drove" && args[1] === "probe" && args.includes("--refresh")) {
        return {
          code: 0,
          stdout: JSON.stringify({
            fullProbe: true,
            agents: [
              { id: "cursor", installed: true, models: cursorModels, defaultModel: cursorModels[0] },
              { id: "grok", installed: true, models: grokModels, defaultModel: grokModels[1] },
            ],
          }),
        };
      }
      return { code: 0, stdout: "{}" };
    },
    props: () => ({ overlay: "ov-cg", main: "t10" }),
    closeOverlay() {},
    theme: () => ({
      popover: "#101010", background: "#141414", foreground: "#fff", muted: "#888", dim: "#777",
      border: "#444", raised: "#1a1a1a", chrome: "#111", hover: "#222", accent: "#3b82f6",
    }),
    settings: () => ({ language: "zh-CN" }),
    notify() {},
    appWindow: () => ({ platform: "linux", width: 1200, height: 900 }),
  };
  const PairDialog = new Function("View", ...Object.keys(dialogGlobals), `${pairDialogSource}; return PairDialog;`)(
    class {}, ...Object.values(dialogGlobals),
  );
  const dialog = new PairDialog();
  const cx = {
    focus_handle: () => ({ focus() {} }),
    spawn(fn: (c: unknown) => Promise<void>) { spawnedBg.push(() => fn(cx)); },
    notify() {},
  };
  dialog.init({ overlay: "ov-cg", main: "t10" }, cx);
  // First spawn is `this.refresh(cx)`; run it directly and confirm it finishes BEFORE `--refresh` completes.
  spawnedBg = [];
  await dialog.refresh(cx);
  expect(dialog.loading).toBe(false);
  expect(dialog.probingModels).toBe(true);
  expect(dialog.catalog.cursor.models).toEqual(["ergou-grok-4.6"]);
  expect(spawnedBg.length).toBe(1);

  // Now run the background `--refresh` task and verify full grok/cursor models populate.
  await spawnedBg[0]();
  expect(dialog.probingModels).toBe(false);
  expect(dialog.catalog.grok.models).toEqual(grokModels);
  expect(dialog.catalog.cursor.models).toEqual(cursorModels);
  expect(h2Calls.some((a) => a[0] === "drove" && a[1] === "probe" && a.includes("--refresh"))).toBe(true);

  // Open dropdown for `grok`: all 4 models render + count badge shows `4`.
  dialog.selectAgent("grok");
  dialog.modelPickerOpen = true;
  const openTree = dialog.render(cx).node;
  expect(textOf(findById(openTree, "pair-model-count"))).toBe("4");
  expect(textOf(findById(openTree, "pair-model-opt-3"))).toBe("magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017");

  // Filter live by typing `"deepseek"`: only matching model remains and badge shows `1/4`.
  filterVal = "deepseek";
  const filteredTree = dialog.render(cx).node;
  expect(textOf(findById(filteredTree, "pair-model-count"))).toBe("1/4");
  expect(textOf(findById(filteredTree, "pair-model-opt-0"))).toBe("magpie/sw-aimodel-transsion-os/deepseek-v4.1-flash-1017");
  expect(findById(filteredTree, "pair-model-opt-1")).toBeNull();
});

test("reviewer access preserves restricted binds and sends explicit downgrades", () => {
  const spec = { reviewer: { agent: "claude", access: "restricted" } };
  const state = reviewerUi.hydrateReviewerState(spec);
  expect(state.reviewerAccess).toBe("restricted");
  const args = reviewerUi.buildReviewerBindArgs(state, {});
  expect(args.slice(-2)).toEqual(["--reviewer-access", "restricted"]);
  state.reviewerAccess = "prompt";
  expect(reviewerUi.buildReviewerBindArgs(state, {}).slice(-2)).toEqual(["--reviewer-access", "prompt"]);
  expect(reviewerUi.hydrateReviewerState({ reviewer: { agent: "claude" } }).reviewerAccess).toBe("prompt");
});

test("Pair composer keeps reviewer access, = syntax, diff flags, and unbind --force", () => {
  const bind = parsePairSlashCommand("/pair codex --reviewer claude --reviewer-access restricted");
  expect(bind.reviewerAccess).toBe("restricted");
  expect(parsePairSlashCommand("/pair codex --reviewer=claude --reviewer-access=restricted --review-rounds=3")).toMatchObject({
    action: "bind", agent: "codex", reviewer: "claude", reviewerAccess: "restricted", reviewRounds: 3,
  });
  expect(parsePairSlashCommand("/pair codex --reviewer-access unknown").action).toBe("invalid");
  expect(parsePairSlashCommand("/pair diff dp_1 --external-repo api --path hello.txt")).toEqual({
    action: "diff", dispatchId: "dp_1", externalRepo: "api", path: "hello.txt",
  });
  expect(parsePairSlashCommand("/pair diff --id dp_2 --external-repo=api --live --attempt")).toEqual({
    action: "diff", dispatchId: "dp_2", externalRepo: "api", live: true, attempt: true,
  });
  expect(parsePairSlashCommand("/pair unbind --force")).toEqual({ action: "unbind", force: true });
});

test("takeover suppresses synthetic pair-pending rows and model/effort resets emit empty clear flags", () => {
  const mainInTakeover = {
    address: "t10",
    labels: {
      "pair.agent": "codex",
      "pair.reviewer.agent": "claude",
      "pair.takeover": "1",
      "pair.phase": "taken_over",
      "pair.status": "ready",
    },
  };
  expect(pairHelpers.synthesizePairPendingKids([mainInTakeover], "t10", [])).toEqual([]);

  // #9: Clearing previously set model/effort emits explicit empty strings so Core clears overrides.
  const subArgs = reviewerUi.buildSubBindArgs(
    { kind: "acp", agent: "codex", model: "", effort: "", hadModel: true, hadEffort: true, fast: false, permissions: "approve-all", sandbox: true, autoCheckpoint: true, autoSyncContext: true },
    { disableEffort: false, disableFast: false },
  );
  expect(subArgs).toContain("--model");
  expect(subArgs[subArgs.indexOf("--model") + 1]).toBe("");
  expect(subArgs).toContain("--effort");
  expect(subArgs[subArgs.indexOf("--effort") + 1]).toBe("");

  const revState = reviewerUi.hydrateReviewerState({ reviewer: { agent: "codex", model: "gpt-5.3", effort: "high" } });
  revState.reviewerModel = "";
  revState.reviewerEffort = "";
  const revArgs = reviewerUi.buildReviewerBindArgs(revState, { codex: { defaultModel: "", models: [], efforts: ["low", "high"] } }, "");
  expect(revArgs[revArgs.indexOf("--reviewer-model") + 1]).toBe("");
  expect(revArgs[revArgs.indexOf("--reviewer-effort") + 1]).toBe("");
});
