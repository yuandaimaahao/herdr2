import { expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";
import { element, findById, loadSpaceHeaders, textOf } from "./test_harness.ts";
import { UI_FEATURES, isDroveSkillId } from "../defaults/shared/ui_features.js";
import { resolvePairUiState } from "../defaults/shared/pair.js";
import { buildCompletionItems, detectComposerTrigger, normalizeAvailableCommands } from "../defaults/mods/peek/acp_model.js";
import { resolveSemanticLabel, resolveSubAgentLabel, buildHoverTooltip, buildLocalFallbackBriefing, mergeBriefingSnapshots, summarizeBriefingButtonState, isAutoCustomName, isTellingTitle } from "../defaults/mods/agents/briefing_model.js";
import { buildGroupedSpaceTree, worktreeMetaForAgent, buildWorktreeMergeOverlaySpec, buildWorktreeCloseOverlaySpec, buildWorktreeRemoveOverlaySpec, buildWorktreeBatchMergeOverlaySpec, formatWorktreeMergeStatus, summarizeGroupWorktreeMerge } from "../defaults/mods/agents/worktree_tree.js";

test("UI_FEATURES keeps Drove code intact while hiding drove skills and composer suggestions by default", () => {
  expect(UI_FEATURES.drove).toBe(false);
  expect(isDroveSkillId("drove")).toBe(true);
  expect(isDroveSkillId("$drove-add")).toBe(true);
  expect(isDroveSkillId("drove-setup")).toBe(true);
  expect(isDroveSkillId("pair")).toBe(false);

  const commands = normalizeAvailableCommands([
    { name: "compact", description: "Compact conversation" },
    { name: "$pair", description: "Pair sub-agent helper" },
    { name: "$drove", description: "Multi-agent DAG orchestration" },
    { name: "drove-add", description: "Add drove DAG task" },
    { name: "drove-setup", description: "Setup drove DAG" },
  ]);
  expect(buildCompletionItems(detectComposerTrigger("$drove"), { commands, files: [], isCodex: true })).toEqual([]);
  expect(
    buildCompletionItems(detectComposerTrigger("/dr"), { commands, files: [], isCodex: true })
      .some((i) => i.label.includes("drove")),
  ).toBe(false);
  expect(
    buildCompletionItems(detectComposerTrigger("/dr"), { commands, files: [], isCodex: true, includeDroveSkills: true })
      .filter((i) => i.label.includes("drove"))
      .map((i) => i.label),
  ).toEqual(["/drove-add", "/drove-setup", "$drove"]);
});

test("Settings hides drove section, keeps Agents & ACP Pair tip concise (no config controls), and filters bundled drove skills", async () => {
  const settingsRoot = new URL("../defaults/frame/settings/", import.meta.url);
  const catalogSrc = await readFile(new URL("catalog.js", settingsRoot), "utf8");
  const sectionNames = (await readdir(new URL("sections/", settingsRoot))).filter((f) => f.endsWith(".js")).sort();
  const sectionSrcs = await Promise.all(sectionNames.map((f) => readFile(new URL(`sections/${f}`, settingsRoot), "utf8")));
  const mainSrc = await readFile(new URL("main.js", settingsRoot), "utf8");
  const cleanPart = (txt: string) =>
    txt
      .replace(/^import\s+[^;]*?from\s+["'](?:\.\.?\/catalog\.js|\.\/sections\/[^"']+)["'];?\s*\n?/gm, "")
      .replace(/from\s+["']\.\.\/shortcuts_model\.js["']/g, 'from "./shortcuts_model.js"')
      .replace(/^export\s+(const|function)\s+/gm, "$1 ");
  const source = [cleanPart(catalogSrc), ...sectionSrcs.map(cleanPart), cleanPart(mainSrc)].join("\n\n");
  const names = [...new Set(
    [...source.matchAll(/^import\s*\{([\s\S]*?)\}\s*from\s*["'][^"']+["'];?/gm)]
      .flatMap((m) => m[1].split(",").map((n) => n.trim()).filter(Boolean)),
  )];

  const elProxy = () => element();
  const uiValues: Record<string, any> = {
    UI_FEATURES,
    isDroveSkillId,
    View: class {},
    div: elProxy,
    v_flex: elProxy,
    h_flex: elProxy,
    svg: elProxy,
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    Input: { new: elProxy },
    Popup: { new: (_id: any, trig: any) => trig },
    Scrollbar: { vertical: () => elProxy() },
    TextareaState: { new: () => ({ on() {}, value: () => "", set_value() {}, set_auto_grow() {} }) },
    Textarea: { new: elProxy },
    ScrollHandle: { new: () => ({}) },
    theme: () => ({}),
    themes: () => [],
    layouts: () => [],
    keys: () => [],
    settings: () => ({ language: "en" }),
    props: () => ({ section: "drove" }),
    checking: () => true,
  };
  const Settings = new Function(
    ...names,
    source
      .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
      .replace("export default class Settings", "class Settings") + "\nreturn Settings;",
  )(...names.map((n) => uiValues[n] ?? (() => undefined)));

  const view = new Settings();
  view.init({}, { focus_handle: () => ({ focus() {} }), spawn() {}, timer: { every() {} } });
  expect(view.section).toBe("look");
  expect(typeof view.loadPairConfig).toBe("undefined");
  expect(findById(view.render({ notify() {}, spawn() {} }).node, "st-s-drove")).toBeNull();

  view.section = "agents";
  view.droveData = {
    skills: {
      bundledSkills: ["herdr2", "pair", "drove", "drove-add", "drove-setup"],
      installedSkills: ["herdr2", "pair", "drove"],
      agents: [],
    },
    agents: { agents: [] },
  };
  const agTree = view.agents({ border: "#333", surface: "#111", dim: "#777", foreground: "#fff", hover: "#222", muted: "#888" }, { notify() {} }).node;
  expect(findById(agTree, "st-ag-pair-tip")).toBeTruthy();
  expect(findById(agTree, "st-ag-pair-card")).toBeNull();
  expect(findById(agTree, "st-ag-pair-autobind")).toBeNull();
  expect(findById(agTree, "st-ag-pair-open")).toBeNull();

  view.section = "skills";
  const skTree = view.render({ notify() {}, spawn() {} }).node;
  const skText = textOf(skTree);
  expect(skText).toContain("herdr2");
  expect(skText).toContain("pair");
  expect(skText).not.toContain("drove-add");
  expect(skText).not.toContain("drove-setup");
  expect(skText).not.toContain("Detected herdr2 pair drove");
});

test("Agents sidebar shows empty Pair card without duplicate header/rail buttons and hides briefing Drove actions", async () => {
  const source = (await readFile(new URL("../defaults/mods/agents/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export default class Agents", "class Agents");
  const pairHelperSource = (await readFile(new URL("../defaults/mods/agents/pair_helpers.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace(/^export /gm, "");
  const overlays: any[] = [];
  const h2Calls: any[] = [];
  const pairHelpers = new Function("run", "h2", "exec", "notify", "openOverlay", "settings", `${pairHelperSource}; return { qualifyPeerAddr, isPairChild, lineageBadgeInfo, synthesizePairPendingKids, openPairDialogFor, launchPendingPairSub, launchPendingPairReviewer, renderEmptyPairCard };`)(
    () => {},
    () => Promise.resolve({ code: 0, stdout: "" }),
    undefined,
    () => {},
    (o: any) => overlays.push(o),
    () => ({ language: "zh-CN" }),
  );
  const spaceHeaders = await loadSpaceHeaders({ formatWorktreeMergeStatus, summarizeGroupWorktreeMerge });

  const makeAgents = (layoutPx: number, extra: Record<string, any> = {}) => {
    const globals: Record<string, any> = {
      resolveSemanticLabel, resolveSubAgentLabel, buildHoverTooltip, buildLocalFallbackBriefing,
      mergeBriefingSnapshots, summarizeBriefingButtonState, isAutoCustomName, isTellingTitle,
      buildGroupedSpaceTree, worktreeMetaForAgent, buildWorktreeMergeOverlaySpec, buildWorktreeCloseOverlaySpec,
      buildWorktreeRemoveOverlaySpec, buildWorktreeBatchMergeOverlaySpec,
      ...spaceHeaders,
      ...pairHelpers,
      UI_FEATURES,
      resolvePairUiState,
      checking: () => true,
      agents: () => [],
      terminals: () => [],
      panes: () => [],
      focused: () => null,
      spaces: () => [],
      layout: () => ({ id: "sidebar", size: { px: layoutPx } }),
      shared: () => "priority",
      settings: () => ({ language: "zh-CN" }),
      theme: () => ({}),
      openOverlay: (o: any) => overlays.push(o),
      h2: (a: any) => { h2Calls.push(a); return Promise.resolve({ code: 0, stdout: "" }); },
      setAgentOrder() {},
      div: element, v_flex: element, h_flex: element, svg: element, image: element,
      ...extra,
    };
    const Agents = new Function("View", "localStorage", "props", "run", ...Object.keys(globals), `${source}; return Agents;`)(
      class {}, { getItem: () => null, setItem() {}, removeItem() {} }, () => ({}), () => {},
      ...Object.values(globals),
    );
    const ag = new Agents();
    ag.init({}, { timer: { every() {} } });
    return ag;
  };

  // 1. Empty sidebar renders Pair guide card, no header ag-pair button
  const emptyTree = makeAgents(268).render({}).node;
  expect(findById(emptyTree, "ag-pair")).toBeNull();
  expect(findById(emptyTree, "ag-pair-empty-card")).toBeTruthy();
  const cta = findById(emptyTree, "ag-pair-empty-cta");
  expect(textOf(cta)).toContain("启动智能体");
  cta.click();
  expect(overlays.pop()).toEqual({ mod: "new-menu", kind: "popup", width: 250, height: 544, props: { pairGuide: true } });

  // 2. Collapsed rail omits duplicate ag-pair-rail
  expect(findById(makeAgents(44).render({}).node, "ag-pair-rail")).toBeNull();

  // 3. Briefing hides drove_question, Open Run, and run-only Inspect
  const brAgents = makeAgents(268, {
    agents: () => [{ address: "a1", acp: true, status: "blocked", program: { name: "Claude" } }],
    terminals: () => [{ address: "a1", acp: true, state: "live", status: "blocked", labels: {} }],
    settings: () => ({ language: "en" }),
    InputState: { new: () => ({ on() {}, value: () => "" }) },
    Input: { new: element },
    Popup: { new: (_id: any, trig: any) => trig },
  });
  brAgents.render({});
  brAgents.resolvedIds = new Set();
  brAgents.replyTexts = new Map();
  brAgents.batchBusy = new Set();
  brAgents.coreBriefing = {
    generatedMs: 1000,
    headline: "Test",
    criticalBlockers: [{ id: "drove_b1", kind: "drove_blocker", title: "Task failed", runId: "r1", status: "error", blockedDownstreamCount: 2 }],
    permissionClusters: [],
    pendingDecisions: [{ id: "drove_q1", kind: "drove_question", question: "Continue?", runId: "r1", messageId: "m1" }],
    readyToReview: [{ id: "drove_r1", kind: "drove_ready", title: "Drove done", runId: "r1", status: "done" }],
    workingItems: [],
    idleItems: [],
  };
  const brTree = brAgents.briefingView({}, { notify() {} }).node;
  expect(findById(brTree, "br-go-drove_b1")).toBeNull();
  expect(findById(brTree, "br-open-drove_r1")).toBeNull();
  expect(textOf(brTree)).not.toContain("Continue?");
  brAgents.focusBriefingTarget({ runId: "r1" });
  expect(h2Calls).toEqual([]);
});
