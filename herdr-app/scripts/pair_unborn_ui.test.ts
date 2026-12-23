import { describe, test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, findById, loadStrippedMod, textOf } from "./test_harness.ts";
import { classifyPairIsolationError, pairIsolationGuidance, manualPairHint } from "../defaults/shared/pair.js";
import { DEFAULT_ACP_ALIAS, extractLiveAcpCatalog, mergeAgentCatalogs } from "../defaults/shared/agent_catalog.js";

const tr = (en: string, zh: string) => zh; // force zh-CN wording for guidance assertions

async function loadErrorCard(run: (...args: any[]) => void = () => {}, close: (id: any) => void = () => {}) {
  return (await loadStrippedMod(
    "../defaults/mods/pair/error_card.js",
    ["div", "v_flex", "h_flex", "run", "props", "closeOverlay", "settings", "pairIsolationGuidance", "classifyPairIsolationError"],
    [element, element, element, run, () => ({ overlay: "ov-1" }), close, () => ({ language: "en" }), pairIsolationGuidance, classifyPairIsolationError],
    ["bindIsolationGuidance", "bindFailureState", "renderPairIsolationCard"],
  )) as any;
}

describe("classifyPairIsolationError", () => {
  test("recognizes current Core no-commits messages with and without a branch", () => {
    const withBranch = "Pair requires an isolated Git worktree, but the bound cwd /repo cannot be isolated: repository has no commits yet (unborn branch 'main')";
    expect(classifyPairIsolationError(withBranch)).toEqual({ kind: "no_commits", branch: "main" });
    const noBranch = "...cannot be isolated: repository has no commits yet";
    expect(classifyPairIsolationError(noBranch)).toEqual({ kind: "no_commits", branch: null });
  });

  test("recognizes legacy no-HEAD and ambiguous-argument errors", () => {
    expect(classifyPairIsolationError("repository has no HEAD commit: git rev-parse HEAD failed")).toEqual({ kind: "no_commits", branch: null });
    expect(classifyPairIsolationError("fatal: ambiguous argument 'HEAD': unknown revision")).toEqual({ kind: "no_commits", branch: null });
  });

  test("recognizes non-Git errors", () => {
    expect(classifyPairIsolationError("not a Git repository")).toEqual({ kind: "not_git_repo" });
    expect(classifyPairIsolationError("not inside a Git work tree (fatal)")).toEqual({ kind: "not_git_repo" });
  });

  test("returns null for unrelated errors", () => {
    expect(classifyPairIsolationError("provider preflight: dirty_main")).toBeNull();
    expect(classifyPairIsolationError("")).toBeNull();
  });
});

describe("pairIsolationGuidance", () => {
  test("zh-CN no_commits copy mentions the directory and allows empty-init", () => {
    const g = pairIsolationGuidance({ kind: "no_commits", branch: "main" }, { cwd: "/repo/wt", mainLabel: "t10", tr });
    expect(g.kind).toBe("no_commits");
    expect(g.canInitEmptyCommit).toBe(true);
    expect(g.branch).toBe("main");
    expect(g.title).toContain("无法绑定副手");
    expect(g.detail).toContain("/repo/wt");
    expect(g.askMainPrompt).toContain("/repo/wt");
  });

  test("en not_git_repo copy forbids empty-init", () => {
    const g = pairIsolationGuidance({ kind: "not_git_repo" }, { cwd: "/repo/wt", tr: (en: string) => en });
    expect(g.kind).toBe("not_git_repo");
    expect(g.canInitEmptyCommit).toBe(false);
    expect(g.title).toContain("not a Git repository");
    expect(g.askMainPrompt).toContain("git init");
  });
});

const pairDialogSource = (await readFile(new URL("../defaults/mods/pair/main.js", import.meta.url), "utf8"))
  .replace(/^(?:import|export\s+\{)[\s\S]*?from\s+"[^"]+";\n/gm, "")
  .replace(/^export\s+default\s+/gm, "")
  .replace(/^export\s+/gm, "");

async function loadPairDialog(opts: { language?: string; h2Impl: (args: string[]) => Promise<any>; notices: any[]; overlays: any[]; runs: any[][] }) {
  const errorCard = await loadErrorCard(
    (...args: any[]) => { opts.runs.push(["run", ...args]); },
    (id: any) => { opts.overlays.push(id); },
  );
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
    classifyPairIsolationError,
    renderPairIsolationCard: errorCard.renderPairIsolationCard,
    bindFailureState: errorCard.bindFailureState,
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
    terminals: () => [{ address: "wsl/t1f5", name: "Main", cwd: "/repo", labels: {} }],
    focused: () => ({ terminal: "wsl/t1f5" }),
    run: (...args: any[]) => { opts.runs.push(["run", ...args]); },
    h2: opts.h2Impl,
    props: () => ({ overlay: "ov-1", main: "wsl/t1f5" }),
    closeOverlay: (id: any) => opts.overlays.push(id),
    theme: () => ({
      popover: "#101010", foreground: "#fff", muted: "#888", dim: "#777", border: "#444",
      raised: "#1a1a1a", chrome: "#111", hover: "#222", accent: "#3b82f6", solid_foreground: "#fff",
    }),
    settings: () => ({ language: opts.language ?? "en" }),
    notify: (n: any) => opts.notices.push(n),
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

function bindFailure(kind: "no_commits" | "not_git_repo") {
  const message = kind === "no_commits"
    ? "Pair requires an isolated Git worktree, but the bound cwd /repo cannot be isolated: repository has no commits yet (unborn branch 'main')"
    : "Pair requires an isolated Git worktree, but the bound cwd /repo cannot be isolated: not a Git repository";
  return { code: 1, stderr: JSON.stringify({ error: { kind: "cannot_isolate", message } }) };
}

async function mountDialog(kind: "no_commits" | "not_git_repo", language = "en") {
  const notices: any[] = [];
  const overlays: any[] = [];
  const runs: any[][] = [];
  const h2Calls: string[][] = [];
  const h2Impl = async (args: string[]) => {
    h2Calls.push(args);
    if (args[1] === "bind") return bindFailure(kind);
    if (args[1] === "status") return { code: 0, stdout: JSON.stringify({ bound: false, manualCliMain: false }) };
    return { code: 0, stdout: "{}" };
  };
  const PairDialog = await loadPairDialog({ language, h2Impl, notices, overlays, runs });
  const dialog = new PairDialog();
  const cx = makeCx();
  dialog.init({ overlay: "ov-1", main: "wsl/t1f5" }, cx);
  dialog.loading = false;
  dialog.agent = "fake";
  await dialog.doBind(cx, "bind");
  const node = dialog.render(cx).node;
  return { dialog, cx, node, notices, overlays, runs, h2Calls };
}

describe("bindFailureState unsupported-Core detection", () => {
  const en = (s: string) => s;

  test("clap flag rejection becomes the unsupported-Core message", async () => {
    const { bindFailureState } = await loadErrorCard();
    const failure = bindFailureState(
      { message: "error: unexpected argument '--init-empty-commit' found" },
      { initEmptyCommit: true, tr: en },
    );
    expect(failure.issue).toBeNull();
    expect(failure.message).toContain("does not support --init-empty-commit yet");
  });

  test("a real empty-initial-commit failure whose hint mentions the flag keeps its own error", async () => {
    const { bindFailureState } = await loadErrorCard();
    const failure = bindFailureState(
      {
        message: "Pair requires an isolated Git worktree, but the bound cwd /repo cannot be isolated: failed creating an empty initial commit: git commit failed: MERGE_HEAD exists",
        hint: "make an initial commit in the bound repository, or re-run `h2 pair bind --init-empty-commit` to create an empty root commit, then retry",
      },
      { initEmptyCommit: true, tr: en },
    );
    expect(failure.issue).toBeNull();
    expect(failure.message).not.toContain("does not support");
    expect(failure.message).toContain("MERGE_HEAD");
  });
});

describe("Pair dialog isolation recovery card", () => {
  test("no_commits shows both buttons and empty-init binds with --init-empty-commit --on", async () => {
    const { dialog, cx, node, h2Calls, notices } = await mountDialog("no_commits", "zh-CN");
    const card = findById(node, "pair-isolation-card");
    expect(card).not.toBeNull();
    expect(textOf(card)).toContain("无法绑定副手");
    expect(findById(node, "pair-init-empty-commit")).not.toBeNull();
    expect(findById(node, "pair-ask-main-init")).not.toBeNull();
    expect(notices[0]?.level).toBe("error");

    h2Calls.length = 0;
    await findById(node, "pair-init-empty-commit").click({}, cx);
    const bindCall = h2Calls.find((a) => a[1] === "bind");
    expect(bindCall).toContain("--init-empty-commit");
    expect(bindCall).toContain("--on");
    expect(bindCall).toContain("wsl");
  });

  test("no_commits ask-main sends agent.send and closes the overlay", async () => {
    const { node, runs, overlays } = await mountDialog("no_commits", "en");
    await findById(node, "pair-ask-main-init").click({}, makeCx());
    const send = runs.find((r) => r[1] === "agent.send");
    expect(send).toBeTruthy();
    expect(send[2].agent).toBe("wsl/t1f5");
    expect(String(send[2].text)).toContain("initial commit");
    expect(overlays).toContain("ov-1");
  });

  test("not_git_repo shows only the ask-main button", async () => {
    const { node } = await mountDialog("not_git_repo", "en");
    expect(findById(node, "pair-isolation-card")).not.toBeNull();
    expect(findById(node, "pair-init-empty-commit")).toBeNull();
    expect(findById(node, "pair-ask-main-init")).not.toBeNull();
  });
});

describe("sidebar pending launch on isolation errors", () => {
  async function launch(language: string, res: any) {
    const notices: any[] = [];
    const overlays: any[] = [];
    const helpers = (await loadStrippedMod(
      "../defaults/mods/agents/pair_helpers.js",
      ["run", "h2", "exec", "notify", "openOverlay", "settings", "manualPairHint", "classifyPairIsolationError", "pairIsolationGuidance"],
      [() => {}, () => Promise.resolve(res), undefined, (n: any) => notices.push(n), (o: any) => overlays.push(o), () => ({ language }), manualPairHint, classifyPairIsolationError, pairIsolationGuidance],
      ["qualifyPeerAddr", "isPairChild", "lineageBadgeInfo", "synthesizePairPendingKids", "openPairDialogFor", "launchPendingPairSub", "launchPendingPairReviewer"],
    )) as any;
    const jobs: Promise<void>[] = [];
    const cx = { spawn: (fn: any) => jobs.push(fn({})) };
    helpers.launchPendingPairSub({ labels: { "pair.main": "t10" } }, {}, cx);
    await Promise.all(jobs);
    return { notices, overlays };
  }

  test("code 0 lastError no_commits toasts clean copy and opens the Pair dialog", async () => {
    const res = { code: 0, stdout: JSON.stringify({ subAddr: null, lastError: "repository has no commits yet (unborn branch 'main')" }) };
    const { notices, overlays } = await launch("zh-CN", res);
    expect(notices).toHaveLength(1);
    expect(String(notices[0].body)).toContain("No commits yet");
    expect(overlays[0]).toMatchObject({ mod: "pair", kind: "dialog" });
  });

  test("non-zero exit not_git_repo toasts clean copy and opens the Pair dialog", async () => {
    const res = { code: 1, stderr: JSON.stringify({ error: { kind: "cannot_isolate", message: "not a Git repository" } }) };
    const { notices, overlays } = await launch("en", res);
    expect(String(notices[0].body)).toContain("not a Git repository");
    expect(overlays[0]).toMatchObject({ mod: "pair", kind: "dialog" });
  });
});
