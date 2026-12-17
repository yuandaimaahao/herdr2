import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, findById, loadStrippedMod, textOf } from "./test_harness.ts";
import { manualPairHint } from "../defaults/shared/pair.js";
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
      taskUi, settings, manualPairHint, DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs,
      View: class {}, div: element, v_flex: element, h_flex: element,
      InputState: { new: () => ({ on() {} }) },
      props: () => ({ main: "dev/t3" }),
      terminals: () => [{ address: "dev/t3", name: "Main" }],
      theme: () => ({}),
      renderHistorySection: () => null, renderWorktreeAlerts: () => null, renderUsageRow: () => null,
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
