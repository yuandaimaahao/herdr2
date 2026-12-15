import { test, expect } from "bun:test";
import { element, findById, textOf, loadStrippedMod } from "./test_harness.ts";

const cx = { notify() {} };

async function loadWorktreesUi(language = "en") {
  let copied = "";
  const settings = () => ({ language });
  const testCx = { notify() {}, write_to_clipboard: (s: string) => { copied = s; } };
  const globals = { settings, div: element, v_flex: element, h_flex: element };
  const mod = await loadStrippedMod(
    "../defaults/mods/pair/worktrees_ui.js",
    Object.keys(globals),
    Object.values(globals),
    ["filterAlertWorktrees", "formatUncoveredSummary", "buildWorktreeGcArgs", "renderWorktreeAlerts"],
  );
  return { ...mod, testCx, getCopied: () => copied };
}

test("filterAlertWorktrees scopes quarantined/needs_attention entries to workspace and preserves protectionMode", async () => {
  const { filterAlertWorktrees, formatUncoveredSummary, buildWorktreeGcArgs } = await loadWorktreesUi("en");
  const report = {
    protectionMode: true,
    stateLoadStatus: "corrupt",
    entries: [
      { checkoutId: "wt_1", state: "worker_live", owner: "/repo/a", path: "/s/pair/worktrees/herdr2-wt-1" },
      {
        checkoutId: "wt_2",
        state: "quarantined",
        owner: "/repo/a",
        path: "/s/pair/worktrees/herdr2-wt-2",
        fingerprint: "fp-123",
        uncovered: [
          { path: ".env", reason: "sensitive" },
          { path: "big.bin", reason: "oversized_file" },
        ],
      },
      { checkoutId: "wt_3", state: "needs_attention", owner: "/repo/other", path: "/s/pair/worktrees/herdr2-wt-3" },
    ],
  };

  const res = filterAlertWorktrees(report, "/repo/a/sub");
  expect(res.protectionMode).toBe(true);
  expect(res.alerts.map((a: any) => a.checkoutId)).toEqual(["wt_2"]);
  expect(formatUncoveredSummary(res.alerts[0].uncovered)).toBe(".env (sensitive), big.bin (oversized_file)");
  expect(buildWorktreeGcArgs(res.alerts[0], "retry")).toEqual(["gc", "--apply", "--checkout", "wt_2", "--retry"]);
  expect(buildWorktreeGcArgs(res.alerts[0], "discard")).toEqual([
    "gc",
    "--apply",
    "--checkout",
    "wt_2",
    "--discard-digest",
    "fp-123",
  ]);
  expect(buildWorktreeGcArgs({ checkoutId: "wt_no_fp", state: "quarantined" }, "discard")).toBeNull();
});

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";
  test(lang + " renders quarantined alert with two-step digest-verified discard and copy path", async () => {
    const { renderWorktreeAlerts, testCx, getCopied } = await loadWorktreesUi(lang);
    const calls: string[][] = [];
    const d: any = {
      mainCwd: "/repo/app",
      busy: null,
      loading: false,
      error: null,
      notice: null,
      worktreeDiscardConfirmId: null,
      worktreeReport: {
        protectionMode: false,
        stateLoadStatus: "loaded",
        entries: [
          {
            checkoutId: "wt_q1",
            state: "quarantined",
            owner: "/repo/app",
            path: "/state/pair/worktrees/herdr2-wt-q1",
            lastError: "uncovered paths prevent automatic cleanup: .env (sensitive)",
            fingerprint: "sha-live-1",
            uncovered: [{ path: ".env", reason: "sensitive" }],
            recoveryRefs: ["refs/herdr2/recovery/retired_wt_q1"],
          },
        ],
      },
      pill: (id: string, label: string, _active: boolean, fn: Function) => element().id(id).child(label).on_click(fn),
      callPair: async (args: string[]) => {
        calls.push(args);
        return { applied: true, released: 1, remaining: [], protectionMode: false, stateLoadStatus: "loaded" };
      },
    };

    const tree1 = renderWorktreeAlerts(d, {})?.node;
    expect(textOf(tree1)).toContain(zh ? "已隔离保护" : "Quarantined");
    expect(textOf(tree1)).toContain(".env (sensitive)");
    expect(textOf(tree1)).toContain("refs/herdr2/recovery/retired_wt_q1");

    // Copy path action works without calling Core.
    findById(tree1, "pair-wt-copy-0").click({}, testCx);
    expect(getCopied()).toBe("/state/pair/worktrees/herdr2-wt-q1");
    expect(calls).toEqual([]);

    // Step 1 of discard only arms confirmation; does NOT call gc yet.
    findById(tree1, "pair-wt-discard-0").click({}, cx);
    expect(d.worktreeDiscardConfirmId).toBe("wt_q1");
    expect(calls).toEqual([]);

    // Step 2 invokes digest-verified gc.
    const tree2 = renderWorktreeAlerts(d, {})?.node;
    await findById(tree2, "pair-wt-discard-confirm-0").click({}, cx);
    expect(calls).toEqual([["gc", "--apply", "--checkout", "wt_q1", "--discard-digest", "sha-live-1"]]);
    expect(renderWorktreeAlerts(d, {})).toBeNull();
  });
}
