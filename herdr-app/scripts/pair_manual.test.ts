import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, findById, loadStrippedMod, textOf } from "./test_harness.ts";
import { manualPairHint, isPairMainCapable, resolvePairUiState } from "../defaults/shared/pair.js";
import { DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs } from "../defaults/shared/agent_catalog.js";

const source = (await readFile(new URL("../defaults/mods/pair/main.js", import.meta.url), "utf8"))
  .replace(/^(?:import|export\s+\{)[\s\S]*?from\s+"[^"]+";\n/gm, "")
  .replace(/^export\s+default\s+/gm, "");
const manualError = { code: 1, stderr: JSON.stringify({ error: { kind: "manual_cli_main", message: "CLI error" } }) };

for (const language of ["zh-CN", "en"]) {
  test(`Pair dialog blocks manual CLI mains and keeps old bindings manageable (${language})`, async () => {
    const calls: string[][] = [];
    const settings = () => ({ language });
    const { taskUi } = await loadStrippedMod("../defaults/mods/pair/task_ui.js", ["settings"], [settings], ["taskUi"]);
    let bound = false;
    const globals = {
      taskUi, settings, manualPairHint, isPairMainCapable, resolvePairUiState, DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs,
      spaces: () => [],
      openOverlay() {},
      View: class {}, div: element, v_flex: element, h_flex: element,
      InputState: { new: () => ({ on() {} }) },
      props: () => ({ main: "dev/t3" }),
      terminals: () => [{ address: "dev/t3", name: "Main" }],
      theme: () => ({}),
      renderHistorySection: () => null, renderWorktreeAlerts: () => null, renderUsageRow: () => null, renderTimelineSection: () => null, resetReplyDraftForRefresh() {},
      resolvePairModelCapabilities: () => ({}),
      h2: async (args: string[]) => {
        calls.push(args);
        if (args[1] === "bind") return manualError;
        if (args[1] !== "status") return { code: 0, stdout: "{}" };
        const binding = bound ? { subAddr: "a4", subLive: true, bindingEpoch: 1, fullSpecInjectedEpoch: 0 } : null;
        return { code: 0, stdout: JSON.stringify({ manualCliMain: true, bound, binding }) };
      },
    };
    const PairDialog = new Function(...Object.keys(globals), `${source}; return PairDialog;`)(...Object.values(globals));
    const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn() {} };
    const dialog = new PairDialog();
    dialog.init({}, cx);
    await dialog.doBind(cx);
    await dialog.refresh(cx);
    const hint = language === "en" ? "New agent or terminal" : "新建智能体或终端";
    const tree = dialog.render(cx).node;
    expect(textOf(findById(tree, "pair-manual-main"))).toContain(hint);
    expect(findById(tree, "pair-act-bind")).toBeNull();
    expect(findById(tree, "pair-act-close")).toBeTruthy();
    await dialog.doBind(cx);
    expect(calls).toEqual([["pair", "status", "--main", "t3", "--on", "dev", "--json"]]);

    bound = true;
    await dialog.refresh(cx);
    const oldBinding = dialog.render(cx).node;
    expect(findById(oldBinding, "pair-act-bind")).toBeNull();
    expect(findById(oldBinding, "pair-act-peek")).toBeTruthy();
    expect(findById(oldBinding, "pair-act-unbind")).toBeTruthy();
    expect(findById(oldBinding, "pair-copy-dispatch")).toBeNull();

    // A shell can also change its foreground process between opening the dialog and binding.
    taskUi.install(dialog, { bound: false });
    expect(dialog.manualCliMain).toBe(false);
    await expect(dialog.callPair(["bind", "--main", "t3"])).rejects.toThrow(hint);
    expect(dialog.manualCliMain).toBe(true);
  });
}

test("sidebar lazy worker and reviewer launch errors direct manual mains to New Agent", async () => {
  const notices: any[] = [];
  const globals = {
    manualPairHint, h2: async () => manualError, notify: (n: any) => notices.push(n),
    settings: () => ({ language: "zh-CN" }),
  };
  const helpers = await loadStrippedMod("../defaults/mods/agents/pair_helpers.js", Object.keys(globals), Object.values(globals),
    ["launchPendingPairSub", "launchPendingPairReviewer"]);
  for (const launch of [helpers.launchPendingPairSub, helpers.launchPendingPairReviewer]) {
    const jobs: Promise<void>[] = [];
    launch({ labels: { "pair.main": "t3" } }, {}, { spawn: (fn: any) => jobs.push(fn({})) });
    await Promise.all(jobs);
    expect(notices.pop()?.body).toContain("新建智能体或终端");
  }
});

test("Pair dialog with no focused main shows guide, hides invalid Bind button, and preserves Save Default", async () => {
  const calls: string[][] = [];
  const overlays: any[] = [];
  const settings = () => ({ language: "zh-CN" });
  const { taskUi } = await loadStrippedMod("../defaults/mods/pair/task_ui.js", ["settings"], [settings], ["taskUi"]);
  const globals = {
    taskUi, settings, manualPairHint, isPairMainCapable, resolvePairUiState, DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs,
    View: class {}, div: element, v_flex: element, h_flex: element,
    InputState: { new: () => ({ on() {}, value: () => "" }) },
    props: () => ({}),
    spaces: () => [],
    terminals: () => [{ address: "t1", name: "zsh", program: { key: "zsh", shell: true, agent: false }, labels: {} }],
    focused: () => ({ terminal: "t1" }),
    openOverlay: (o: any) => overlays.push(o),
    closeOverlay() {},
    theme: () => ({}),
    renderSubConfigFields: () => element(), renderReviewerConfigCard: () => element(),
    renderHistorySection: () => null, renderWorktreeAlerts: () => null, renderUsageRow: () => null, renderTimelineSection: () => null, resetReplyDraftForRefresh() {},
    resolvePairModelCapabilities: () => ({ disableFast: false, disableReasoning: false }),
    h2: async (args: string[]) => { calls.push(args); return { code: 0, stdout: "{}" }; },
  };
  const PairDialog = new Function(...Object.keys(globals), `${source}; return PairDialog;`)(...Object.values(globals));
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn() {} };
  const dialog = new PairDialog();
  dialog.init({}, cx);
  await dialog.refresh(cx);
  const tree = dialog.render(cx).node;
  expect(findById(tree, "pair-no-main-guide")).toBeTruthy();
  expect(findById(tree, "pair-act-bind")).toBeNull();
  expect(findById(tree, "pair-act-def")).toBeTruthy();
  findById(tree, "pair-guide-new-agent").click();
  expect(overlays).toEqual([{ mod: "new-menu", kind: "popup", width: 250, height: 544, props: { pairGuide: true } }]);
  const beforeCalls = calls.length;
  await dialog.doBind(cx, "bind");
  expect(calls.length).toBe(beforeCalls);

  // Focused remote Pair child with short pair.main keeps its machine prefix via resolvePairUiState
  let remoteFocused: any = { terminal: "dev/a2" };
  const remoteDlg = new (new Function(
    ...Object.keys({ ...globals, focused: () => remoteFocused, terminals: () => [{ address: "dev/t1", state: "live", program: { key: "claude" }, labels: {} }, { address: "dev/a2", acp: true, state: "live", labels: { "pair.role": "sub", "pair.main": "t1" } }] }),
    `${source}; return PairDialog;`,
  )(...Object.values({ ...globals, focused: () => remoteFocused, terminals: () => [{ address: "dev/t1", state: "live", program: { key: "claude" }, labels: {} }, { address: "dev/a2", acp: true, state: "live", labels: { "pair.role": "sub", "pair.main": "t1" } }] })))();
  remoteDlg.init({}, cx);
  expect(remoteDlg.mainFull).toBe("dev/t1");
  expect(remoteDlg.machine).toBe("dev");
  expect(remoteDlg.mainLocal).toBe("t1");
});
