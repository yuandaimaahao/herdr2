import { describe, test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, loadStrippedMod, textOf } from "./test_harness.ts";
import { manualPairHint } from "../defaults/shared/pair.js";
import { DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs } from "../defaults/shared/agent_catalog.js";

async function loadPairHelpers(language: string, h2Result: any) {
  const notices: any[] = [];
  const runs: any[] = [];
  const helpers = (await loadStrippedMod(
    "../defaults/mods/agents/pair_helpers.js",
    ["run", "h2", "exec", "notify", "openOverlay", "settings", "manualPairHint"],
    [
      (...args: unknown[]) => {
        runs.push(["run", ...args]);
        return { code: 0, stdout: "" };
      },
      (...args: unknown[]) => {
        runs.push(["h2", ...args]);
        return Promise.resolve(h2Result);
      },
      undefined,
      (n: any) => notices.push(n),
      () => {},
      () => ({ language }),
      manualPairHint,
    ],
    [
      "qualifyPeerAddr",
      "isPairChild",
      "lineageBadgeInfo",
      "synthesizePairPendingKids",
      "openPairDialogFor",
      "launchPendingPairSub",
      "launchPendingPairReviewer",
    ],
  )) as any;
  return { helpers, notices, runs };
}

async function launchPending(kind: "sub" | "reviewer", res: any, language = "en") {
  const { helpers, notices, runs } = await loadPairHelpers(language, res);
  const jobs: Promise<void>[] = [];
  const cx = { spawn: (fn: any) => jobs.push(fn({})) };
  const k = { labels: { "pair.main": "t3" } };
  if (kind === "reviewer") helpers.launchPendingPairReviewer(k, {}, cx);
  else helpers.launchPendingPairSub(k, {}, cx);
  await Promise.all(jobs);
  return { notices, runs };
}

describe("pair pending launch error surfacing", () => {
  test("code 0 with empty target address and lastError shows an error toast", async () => {
    for (const kind of ["sub", "reviewer"] as const) {
      const res = {
        code: 0,
        stdout: JSON.stringify({
          subAddr: null,
          reviewerAddr: null,
          lastError: "provider preflight: in_progress_op (finish the active operation)",
        }),
      };
      const { notices, runs } = await launchPending(kind, res);
      expect(notices).toHaveLength(1);
      expect(notices[0].level).toBe("error");
      expect(String(notices[0].body)).toContain("provider preflight: in_progress_op");
      expect(runs.filter((entry) => entry[0] === "run")).toEqual([]);
    }
  });

  test("code 0 with empty target address and no lastError shows a bilingual fallback", async () => {
    for (const kind of ["sub", "reviewer"] as const) {
      const en = await launchPending(kind, { code: 0, stdout: "{}" }, "en");
      expect(en.notices[0].level).toBe("error");
      expect(String(en.notices[0].body)).toContain("isolation is not ready");
      const zh = await launchPending(kind, { code: 0, stdout: "{}" }, "zh-CN");
      expect(zh.notices[0].level).toBe("error");
      expect(String(zh.notices[0].body)).toContain("隔离工作区尚未就绪");
    }
  });

  test("non-zero exit surfaces RpcError message and hint from stderr or stdout", async () => {
    const payload = JSON.stringify({
      error: {
        kind: "cannot_isolate",
        message: "provider preflight: dirty_main",
        data: { hint: "commit or stash owner edits" },
      },
    });
    for (const [kind, channel] of [
      ["sub", "stderr"],
      ["reviewer", "stdout"],
    ] as const) {
      const res = {
        code: 1,
        stderr: channel === "stderr" ? payload : "",
        stdout: channel === "stdout" ? payload : "",
      };
      const { notices } = await launchPending(kind, res);
      expect(notices).toHaveLength(1);
      expect(notices[0].level).toBe("error");
      expect(String(notices[0].body)).toContain("provider preflight: dirty_main");
      expect(String(notices[0].body)).toContain("commit or stash owner edits");
    }
  });
});

describe("pair pending launch uses eager bind semantics", () => {
  test("sub and reviewer pending rows never request --lazy", async () => {
    const sub = await launchPending("sub", { code: 0, stdout: JSON.stringify({ subAddr: "a2", status: "ready" }) });
    expect(sub.runs).toContainEqual(["h2", ["pair", "bind", "--main", "t3", "--json"], { timeout: 60000 }]);
    expect(sub.runs.find((r: any) => r[0] === "h2")?.[1]).not.toContain("--lazy");

    const rev = await launchPending("reviewer", { code: 0, stdout: JSON.stringify({ subAddr: "a2", reviewerAddr: "a3", status: "ready" }) });
    const call = rev.runs.find((r: any) => r[0] === "h2")?.[1];
    expect(call).toEqual(["pair", "bind", "--main", "t3", "--spawn-reviewer", "--json"]);
    expect(call).not.toContain("--lazy");
  });

  test("starting and awaiting-user main labels synthesize actionable pending reasons", async () => {
    const { helpers } = await loadPairHelpers("en", { code: 0, stdout: "{}" });
    const mainRec = {
      address: "t10",
      labels: { "pair.agent": "codex", "pair.status": "starting", "pair.kind": "acp" },
    };
    const starting = helpers.synthesizePairPendingKids([mainRec], "t10", [])[0];
    expect(starting.status_reason).toContain("starting");
    const awaiting = helpers.synthesizePairPendingKids(
      [{ address: "t10", labels: { ...mainRec.labels, "pair.status": "awaiting_user" } }],
      "t10",
      [],
    )[0];
    expect(awaiting.status_reason).toContain("needs your action");
  });
});

describe("pair pending row synthesis error propagation", () => {
  test("synthesizePairPendingKids propagates pair.error into sub and reviewer rows", async () => {
    const { helpers } = await loadPairHelpers("en", { code: 0, stdout: "{}" });
    const pairError = "provider preflight: in_progress_op (finish the active operation)";
    const mainRec = {
      address: "t10",
      labels: {
        "pair.agent": "codex",
        "pair.status": "error",
        "pair.error": pairError,
        "pair.reviewer.agent": "claude",
        "pair.reviewer.kind": "acp",
      },
    };
    const rows = helpers.synthesizePairPendingKids([mainRec], "t10", []);
    const sub = rows.find((r: any) => r.address === "pair-pending:t10");
    const rev = rows.find((r: any) => r.address === "pair-reviewer-pending:t10");
    expect(sub.status_reason).toBe(pairError);
    expect(sub.labels["pair.error"]).toBe(pairError);
    expect(sub.labels["pair.status"]).toBe("error");
    expect(rev.status_reason).toBe(pairError);
    expect(rev.labels["pair.error"]).toBe(pairError);

    const noErrorMain = { address: "t10", labels: { ...mainRec.labels, "pair.error": "" } };
    const fallback = helpers
      .synthesizePairPendingKids([noErrorMain], "t10", [])
      .find((r: any) => r.address === "pair-pending:t10");
    expect(fallback.status_reason).toBe("Paired sub-agent failed to start");
  });
});

const pairDialogSource = (await readFile(new URL("../defaults/mods/pair/main.js", import.meta.url), "utf8"))
  .replace(/^(?:import|export\s+\{)[\s\S]*?from\s+"[^"]+";\n/gm, "")
  .replace(/^export\s+default\s+/gm, "")
  .replace(/^export\s+/gm, "");

function loadPairDialog({
  language = "en",
  h2Impl,
  notices,
  overlays,
}: {
  language?: string;
  h2Impl: (args: string[]) => Promise<any>;
  notices: any[];
  overlays: any[];
}) {
  const taskUi = {
    unavailable: () => false,
    awaitingFirstDispatch: () => false,
    install() {},
    worker: () => ({ label: "Ready", color: "#22c55e" }),
    latest: () => null,
    render: () => null,
    refresh: async () => {},
    unbind: async () => {},
    expand: async () => {},
  };
  const globals: Record<string, unknown> = {
    taskUi,
    manualPairHint,
    renderRollbackPreview: () => null,
    buildSubBindArgs: () => ["--agent", "fake"],
    renderSubConfigFields: () => null,
    renderWorktreeAlerts: () => null,
    renderTimelineSection: () => null,
    resetReplyDraftForRefresh() {},
    View: class {},
    div: element,
    v_flex: element,
    h_flex: element,
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    terminals: () => [{ address: "t10", name: "Main", cwd: "/repo", labels: {} }],
    focused: () => ({ terminal: "t10" }),
    run() {},
    h2: h2Impl,
    props: () => ({ overlay: "ov-1", main: "t10" }),
    closeOverlay: (id: any) => overlays.push(id),
    theme: () => ({
      popover: "#101010",
      foreground: "#fff",
      muted: "#888",
      dim: "#777",
      border: "#444",
      raised: "#1a1a1a",
      chrome: "#111",
      hover: "#222",
      accent: "#3b82f6",
    }),
    settings: () => ({ language }),
    notify: (n: any) => notices.push(n),
    checking: () => false,
    appWindow: () => ({ platform: "linux", width: 1200, height: 900 }),
    resolvePairModelCapabilities: () => ({ disableEffort: false, disableFast: false, efforts: [] }),
    clampReviewRounds: (n: any) => n,
    pickHeterogeneousReviewerAgent: (a: any) => a,
    buildReviewerBindArgs: () => [],
    hydrateReviewerState: () => ({}),
    normalizeCliPreset: (a: any) => a,
    modelDropdown: () => null,
    renderUsageRow: () => null,
    renderHistorySection: () => null,
    renderReviewerConfigCard: () => null,
    DEFAULT_ACP_ALIAS,
    normalizeCatalogMap: (x: any) => x ?? {},
    extractLiveAcpCatalog,
    mergeAgentCatalogs,
    needsCatalogFullProbe: () => false,
  };
  const PairDialog = new Function("View", ...Object.keys(globals), `${pairDialogSource}; return PairDialog;`)(
    class {},
    ...Object.values(globals),
  );
  return PairDialog as any;
}

function makeCx() {
  return { focus_handle: () => ({ focus() {} }), notify() {}, spawn() {} } as any;
}

describe("Pair dialog bind error surfacing", () => {
  test("doBind surfaces message and hint and keeps the dialog open", async () => {
    const notices: any[] = [];
    const overlays: any[] = [];
    const h2Impl = async () => ({
      code: 1,
      stderr: JSON.stringify({
        error: {
          kind: "cannot_isolate",
          message: "provider preflight: in_progress_op",
          data: { hint: "finish the active operation" },
        },
      }),
    });
    const PairDialog = loadPairDialog({ h2Impl, notices, overlays });
    const dialog = new PairDialog();
    const cx = makeCx();
    dialog.init({ overlay: "ov-1", main: "t10" }, cx);
    dialog.loading = false;
    await dialog.doBind(cx, "bind");
    expect(dialog.error).toContain("provider preflight: in_progress_op");
    expect(dialog.error).toContain("finish the active operation");
    expect(notices).toHaveLength(1);
    expect(notices[0].level).toBe("error");
    expect(String(notices[0].body)).toContain("finish the active operation");
    expect(overlays).toEqual([]);
  });

  test("doBind treats missing subAddr as an error with lastError or bilingual fallback", async () => {
    for (const language of ["en", "zh-CN"]) {
      for (const withError of [true, false]) {
        const notices: any[] = [];
        const overlays: any[] = [];
        const binding = {
          mainAddr: "t10",
          subAddr: null,
          status: "error",
          lastError: withError ? "provider preflight: in_progress_op" : null,
        };
        const h2Impl = async (args: string[]) =>
          args[0] === "pair" && args[1] === "bind"
            ? { code: 0, stdout: JSON.stringify(binding) }
            : { code: 0, stdout: "{}" };
        const PairDialog = loadPairDialog({ language, h2Impl, notices, overlays });
        const dialog = new PairDialog();
        const cx = makeCx();
        dialog.init({ overlay: "ov-1", main: "t10" }, cx);
        dialog.loading = false;
        await dialog.doBind(cx, "bind");
        if (withError) {
          expect(dialog.error).toContain("provider preflight: in_progress_op");
        } else {
          expect(dialog.error).toContain(language === "en" ? "isolated workspace is not ready" : "隔离工作区尚未就绪");
        }
        expect(notices).toHaveLength(1);
        expect(notices[0].level).toBe("error");
        expect(overlays).toEqual([]);
      }
    }
  });

  test("doBind keeps the dialog open with startup state for awaiting_user and starting workers", async () => {
    for (const status of ["awaiting_user", "starting"]) {
      const notices: any[] = [];
      const overlays: any[] = [];
      const view = {
        mainAddr: "t10",
        subAddr: "a2",
        subLive: true,
        status,
        startupMessage: status === "awaiting_user" ? "Resolve the trust prompt in worker terminal" : "Worker starting",
        bindingEpoch: 1,
        fullSpecInjectedEpoch: 0,
      };
      const h2Impl = async (args: string[]) =>
        args[0] === "pair" && args[1] === "bind"
          ? { code: 0, stdout: JSON.stringify(view) }
          : { code: 0, stdout: JSON.stringify(view) };
      const PairDialog = loadPairDialog({ h2Impl, notices, overlays });
      const dialog = new PairDialog();
      const cx = makeCx();
      dialog.init({ overlay: "ov-1", main: "t10" }, cx);
      dialog.loading = false;
      await dialog.doBind(cx, "bind");
      expect(overlays).toEqual([]);
      expect(dialog.binding?.status).toBe(status);
      expect(dialog.binding?.subAddr).toBe("a2");
      expect(String(dialog.notice)).toContain(view.startupMessage);
      expect(notices).toHaveLength(1);
      expect(notices[0].level).toBe("info");
      expect(String(notices[0].body)).toContain("a2");
    }
  });

  test("openWorker peeks the real eager worker and closes the dialog", () => {
    const notices: any[] = [];
    const overlays: any[] = [];
    const PairDialog = loadPairDialog({ h2Impl: async () => ({ code: 0, stdout: "{}" }), notices, overlays });
    const dialog = new PairDialog();
    const cx = makeCx();
    dialog.init({ overlay: "ov-1", main: "t10" }, cx);
    dialog.binding = { subAddr: "a2", subLive: true, status: "awaiting_user" };
    dialog.openWorker();
    expect(overlays).toEqual(["ov-1"]);
  });

  test("render shows persisted binding lastError banner for error state only", () => {
    const notices: any[] = [];
    const overlays: any[] = [];
    const PairDialog = loadPairDialog({ h2Impl: async () => ({ code: 0, stdout: "{}" }), notices, overlays });
    const dialog = new PairDialog();
    const cx = makeCx();
    dialog.init({ overlay: "ov-1", main: "t10" }, cx);
    dialog.loading = false;
    dialog.error = null;
    dialog.binding = { status: "error", subAddr: null, lastError: "provider preflight: in_progress_op" };
    expect(textOf(dialog.render(cx).node)).toContain("provider preflight: in_progress_op");

    dialog.binding = { status: "ready", subAddr: "a2", lastError: "stale error" };
    expect(textOf(dialog.render(cx).node)).not.toContain("stale error");
  });
});
