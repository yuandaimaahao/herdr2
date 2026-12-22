import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import * as acpModel from "../defaults/mods/peek/acp_model.js";
import {
  createPtyEchoStore,
  echoMatchesUserEntry,
  mergePtyEchoEntries,
  reconcilePtyEchoes,
} from "../defaults/mods/peek/pty_echo.js";
import { manualPairHint } from "../defaults/shared/pair.js";
import * as eventProjection from "../defaults/mods/peek/event_projection.js";
import * as markdownHelpers from "../defaults/mods/peek/markdown_helpers.js";

function deferred<T = any>() {
  let resolveFn!: (v: T) => void;
  let rejectFn!: (e: any) => void;
  const promise = new Promise<T>((res, rej) => {
    resolveFn = res;
    rejectFn = rej;
  });
  return { promise, resolve: resolveFn, reject: rejectFn };
}

async function loadPeekHarness(overrides: Record<string, any> = {}) {
  const peekDir = resolve(import.meta.dir, "../defaults/mods/peek");
  const mainSrc = await readFile(resolve(peekDir, "main.js"), "utf8");
  const stripped = mainSrc
    .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
    .replace(/^export\s+default\s+class\s+Peek\b/m, "class Peek");

  const mockScrollHandle = {
    offset: () => ({ x: 0, y: 0 }),
    max_offset: () => ({ x: 0, y: 2000 }),
    set_offset: () => {},
    set_stick_to_bottom: () => {},
    is_stick_to_bottom: () => true,
    scroll_to_bottom: () => {},
    scroll_to_item: () => {},
    on_scroll: () => true,
    release: () => true,
  };

  const makeEl = (): any => {
    const proxy: any = new Proxy(
      {},
      {
        get(_t, prop) {
          if (prop === "when") return (_c: any, fn: any) => (typeof fn === "function" && _c ? fn(proxy) : proxy);
          return () => proxy;
        },
      },
    );
    return proxy;
  };

  const state = {
    propsVal: overrides.props ?? { terminal: "t1", acp: true, pty: true, tab: true, pane: "p1" },
    terminalsVal: overrides.terminals ?? [
      { address: "t1", state: "live", status: "idle", turn: 1, cwd: "/repo", labels: { "herdr.view": "peek" } },
      { address: "t2", state: "live", status: "idle", turn: 1, cwd: "/repo", labels: { "herdr.view": "peek" } },
    ],
    agentsVal: overrides.agents ?? [],
    panesVal: overrides.panes ?? [{ pane: "p1", tab: "tab1", terminal: "t1", structured: true, focused: true }],
    spacesVal: overrides.spaces ?? [],
    focusedVal: overrides.focused ?? { space: "s1", tab: "tab1", pane: "p1", terminal: "t1" },
    sharedMap: new Map<string, any>(),
  };

  const makeInputState = () => {
    let val = "";
    return {
      value: () => val,
      set_value: (v: string) => { val = String(v ?? ""); },
      set_auto_grow: () => {},
      set_submit_on_enter: () => {},
      set_before_key: () => {},
      set_ghost_text: () => {},
      on: () => {},
      focus: () => {},
    };
  };

  const h2Calls: Array<{ args: string[]; opts?: any }> = [];
  const defaultH2 = async (args: string[], opts?: any) => {
    h2Calls.push({ args, opts });
    return { code: 0, stdout: "{}", stderr: "" };
  };

  const env: Record<string, any> = {
    View: class {},
    div: makeEl,
    image: makeEl,
    svg: makeEl,
    h_flex: makeEl,
    v_flex: makeEl,
    Popup: { new: makeEl },
    TextareaState: { new: makeInputState },
    Textarea: { new: makeEl },
    InputState: { new: makeInputState },
    Input: { new: makeEl },
    TextView: { markdown: makeEl },
    ScrollHandle: { new: () => mockScrollHandle },
    agents: () => state.agentsVal,
    terminals: () => state.terminalsVal,
    panes: () => state.panesVal,
    spaces: () => state.spacesVal,
    focused: () => state.focusedVal,
    run: () => null,
    theme: () => ({ foreground: "#fff", background: "#000", surface: "#111", border: "#222", muted: "#888", dim: "#666", raised: "#1a1a1a", hover: "#222" }),
    settings: () => ({ language: "en", dark: true }),
    home: () => "/home/test",
    props: () => state.propsVal,
    closeOverlay: () => {},
    openOverlay: () => "ov1",
    checking: () => false,
    h2: overrides.h2 ?? defaultH2,
    exec: async () => ({ code: 0, stdout: "", stderr: "" }),
    notify: () => {},
    shared: (k: string) => state.sharedMap.get(k),
    setShared: (k: string, v: any) => { state.sharedMap.set(k, v); },
    nextCommand: undefined,
    keys: () => [],
    appWindow: () => ({}),
    readImageDataUrl: async () => null,
    pasteClipboardAttachments: () => [],
    prepareAttachments: () => [],
    pickAttachments: async () => [],
    buildConversationItems: acpModel.buildConversationItems,
    buildPtySessionBadges: acpModel.buildPtySessionBadges,
    detectPtySessionReset: acpModel.detectPtySessionReset,
    summarizeActivityGroup: acpModel.summarizeActivityGroup,
    toolIconPath: acpModel.toolIconPath,
    isQuestionTool: acpModel.isQuestionTool,
    formatTime: acpModel.formatTime,
    shortenPath: acpModel.shortenPath,
    normalizeConfigOptions: acpModel.normalizeConfigOptions,
    filterConfigChoices: acpModel.filterConfigChoices,
    normalizeInboxItems: acpModel.normalizeInboxItems,
    parseToolDetail: acpModel.parseToolDetail,
    resolveEffortVisual: acpModel.resolveEffortVisual,
    resolvePeerAddress: acpModel.resolvePeerAddress,
    isImageAttachment: acpModel.isImageAttachment,
    formatAttachmentBytes: acpModel.formatAttachmentBytes,
    attachmentDisplayName: acpModel.attachmentDisplayName,
    extractTurnFilePatch: acpModel.extractTurnFilePatch,
    resolveChangedFilePath: acpModel.resolveChangedFilePath,
    isAbsoluteFilePath: acpModel.isAbsoluteFilePath,
    extractTranscriptPromptHistory: acpModel.extractTranscriptPromptHistory,
    mergePromptHistory: acpModel.mergePromptHistory,
    stepPromptHistory: acpModel.stepPromptHistory,
    isCodexAgentRecord: acpModel.isCodexAgentRecord,
    normalizeAvailableCommands: acpModel.normalizeAvailableCommands,
    detectComposerTrigger: acpModel.detectComposerTrigger,
    buildCompletionItems: acpModel.buildCompletionItems,
    applyComposerCompletion: acpModel.applyComposerCompletion,
    parseTaskSlashCommand: acpModel.parseTaskSlashCommand,
    parsePairSlashCommand: acpModel.parsePairSlashCommand,
    manualPairHint,
    supportsPairMain: () => false,
    resolveAcpAuthErrorAction: acpModel.resolveAcpAuthErrorAction,
    normalizePendingQuestion: acpModel.normalizePendingQuestion,
    createQuestionDraft: acpModel.createQuestionDraft,
    getQuestionFocusIndex: acpModel.getQuestionFocusIndex,
    stepQuestionFocus: acpModel.stepQuestionFocus,
    buildQuestionSubmission: acpModel.buildQuestionSubmission,
    linkifyFilePaths: (s: string) => s,
    resolveLinkPaths: acpModel.resolveLinkPaths,
    parseClickableFileLink: acpModel.parseClickableFileLink,
    renderMermaidSvg: () => ({ ok: false }),
    renderMathSvg: () => ({ ok: false }),
    rewriteInlineMathInMarkdown: (s: string) => s,
    escapeXml: (s: string) => s,
    renderAcpPredictBanner: () => makeEl(),
    renderAcpQuestionCard: () => makeEl(),
    createPtyEchoStore,
    ...eventProjection,
    ...markdownHelpers,
    withShortcut: (text: string) => text,
    shortcutFor: () => "",
    renderEventStreamPanel: () => makeEl(),
    renderEventDegradedBanner: () => makeEl(),
    renderPtyBlockedBanner: () => makeEl(),
    renderTerminalSnapshot: () => makeEl(),
    ...overrides.env,
  };

  const factory = new Function(...Object.keys(env), `${stripped}\nreturn Peek;`);
  const Peek = factory(...Object.values(env));

  const cx = {
    notifyCount: 0,
    notify() { this.notifyCount += 1; },
    focus_handle: () => ({ focus: () => {} }),
    spawn: () => {},
    timer: { every: () => {}, after: () => ({}) },
  };

  const inst = new Peek();
  inst.init(state.propsVal, cx);
  return { inst, cx, state, h2Calls };
}

function userBodies(inst: any) {
  const conv = inst.getConversationItems(inst.term(), inst.status(), inst.isPtyMode());
  return conv.items.filter((it: any) => it.kind === "user").map((it: any) => ({
    body: it.body,
    attachments: it.attachments,
  }));
}

describe("pty_echo pure reconciliation helpers", () => {
  test("reconciles repeated identical messages 1-to-1 FIFO with baseline advancement", () => {
    const store = createPtyEchoStore();
    const initial = [{ kind: "user", turn: 1, text: "ok", attachments: [], ts_ms: 1000 }];

    store.add("t1", { text: "ok", matchText: "ok", serverEntries: initial, turn: 2, ts_ms: 5000 });
    store.add("t1", { text: "ok", matchText: "ok", serverEntries: initial, turn: 2, ts_ms: 5100 });
    expect(store.size("t1")).toBe(2);

    // Pre-flush poll with only the original turn 1 "ok": both echoes stay pending.
    store.reconcile("t1", initial);
    expect(store.size("t1")).toBe(2);
    expect(store.merge("t1", initial).filter((e: any) => e.kind === "user")).toHaveLength(3);

    // Second "ok" lands on server: only the first echo drops; second advances baseline to 2.
    const withSecond = [
      ...initial,
      { kind: "user", turn: 2, text: "ok", attachments: [], ts_ms: 5050 },
    ];
    store.reconcile("t1", withSecond);
    expect(store.size("t1")).toBe(1);
    expect(store.merge("t1", withSecond).filter((e: any) => e.kind === "user")).toHaveLength(3);

    // Same snapshot polled again must NOT drop the remaining echo against U1.
    store.reconcile("t1", withSecond);
    expect(store.size("t1")).toBe(1);

    // Third "ok" lands on server: remaining echo reconciles cleanly.
    const withThird = [
      ...withSecond,
      { kind: "user", turn: 3, text: "ok", attachments: [], ts_ms: 5200 },
    ];
    store.reconcile("t1", withThird);
    expect(store.size("t1")).toBe(0);
    expect(store.merge("t1", withThird)).toBe(withThird);
  });

  test("handles out-of-order matches without swallowing earlier unmatched echoes", () => {
    const store = createPtyEchoStore();
    const initial = [{ kind: "user", turn: 1, text: "init", attachments: [], ts_ms: 1000 }];
    store.add("t1", { text: "alpha", matchText: "alpha", serverEntries: initial, turn: 2, ts_ms: 5000 });
    store.add("t1", { text: "beta", matchText: "beta", serverEntries: initial, turn: 2, ts_ms: 5100 });

    const withBeta = [...initial, { kind: "user", turn: 2, text: "beta", attachments: [], ts_ms: 5150 }];
    store.reconcile("t1", withBeta);
    expect(store.list("t1").map((e: any) => e.text)).toEqual(["alpha"]);

    const withBoth = [...withBeta, { kind: "user", turn: 2, text: "alpha", attachments: [], ts_ms: 5200 }];
    store.reconcile("t1", withBoth);
    expect(store.size("t1")).toBe(0);
  });

  test("reconciles image, collision-suffixed staged paths, directory summaries, and attachment-only sends", () => {
    const store = createPtyEchoStore();
    const base: any[] = [];

    // Image + text where Core appends staged collision-suffixed path and returns attachments: [].
    store.add("t1", {
      text: "check this",
      matchText: "check this",
      attachments: [{ kind: "image", name: "screen shot.png", path: "/tmp/screen shot.png", mimeType: "image/png", bytes: 1234 }],
      serverEntries: base,
      turn: 1,
      ts_ms: 10_000,
    });
    // Unrelated message starting with the same prefix must NOT match.
    const unrelated = [{ kind: "user", turn: 1, text: "check this other bug", attachments: [], ts_ms: 10_100 }];
    store.reconcile("t1", unrelated);
    expect(store.size("t1")).toBe(1);

    // Core staged path (`screen_shot-2.png`) matches cleanly.
    const staged = [
      { kind: "user", turn: 1, text: "check this /state/files/t1/screen_shot-2.png", attachments: [], ts_ms: 10_200 },
    ];
    store.reconcile("t1", staged);
    expect(store.size("t1")).toBe(0);

    // Image-only send (empty text).
    store.add("t1", {
      text: "",
      matchText: "",
      attachments: [{ kind: "image", name: "only.png", path: "/tmp/only.png", mimeType: "image/png", bytes: 500 }],
      serverEntries: staged,
      turn: 2,
      ts_ms: 11_000,
    });
    store.reconcile("t1", [...staged, { kind: "user", turn: 2, text: "/state/files/t1/only.png", attachments: [], ts_ms: 11_100 }]);
    expect(store.size("t1")).toBe(0);

    // Directory attachment with summary.
    store.add("t1", {
      text: "summarize",
      matchText: "summarize\n\n[Attached folder: /repo/src]",
      attachments: [{ kind: "directory", name: "src", path: "/repo/src", summary: "[Attached folder: /repo/src]" }],
      serverEntries: staged,
      turn: 2,
      ts_ms: 12_000,
    });
    store.reconcile("t1", [...staged, { kind: "user", turn: 2, text: "summarize\n\n[Attached folder: /repo/src] /repo/src", attachments: [], ts_ms: 12_100 }]);
    expect(store.size("t1")).toBe(0);
  });

  test("guards against historical matches with timestamp floor and allows exact line match for folded entries", () => {
    const store = createPtyEchoStore();
    store.add("t1", { text: "ok", matchText: "ok", serverEntries: [], turn: 1, ts_ms: 10_000 });
    const [echo] = store.list("t1");

    // Older entry before submit must not swallow the new echo even when baseline is 0.
    expect(echoMatchesUserEntry(echo, { kind: "user", text: "ok", ts_ms: 4_000 })).toBe(false);
    // Exact token inside another word must not match.
    expect(echoMatchesUserEntry(echo, { kind: "user", text: "line one\nbroken line", ts_ms: 10_500 })).toBe(false);
    // Exact folded line (agy style) matches.
    expect(echoMatchesUserEntry(echo, { kind: "user", text: "part A\nok", ts_ms: 10_000 })).toBe(true);
    // Wrapped <h2 from="..."> envelope matches.
    expect(echoMatchesUserEntry(echo, { kind: "user", text: '<h2 from="t2">\nok\n</h2>', ts_ms: 10_100 })).toBe(true);
    // Whole-second truncation (10000 vs 10850) still matches within 2s skew.
    const truncatedEcho = { ...echo, ts_ms: 10_850 };
    expect(echoMatchesUserEntry(truncatedEcho, { kind: "user", text: "ok", ts_ms: 10_000 })).toBe(true);

    // Pure functions keep array references intact when unchanged.
    expect(reconcilePtyEchoes([{ kind: "user", text: "nope", ts_ms: 11_000 }], [echo])).toEqual([echo]);
    const refArr = [echo];
    expect(reconcilePtyEchoes([{ kind: "user", text: "nope", ts_ms: 11_000 }], refArr)).toBe(refArr);
    const server = [{ kind: "user", text: "a", ts_ms: 1 }];
    expect(mergePtyEchoEntries(server, [])).toBe(server);
  });

  test("memoizes merged arrays and drops stale echoes after transcript cap shrinkage", () => {
    const store = createPtyEchoStore();
    const server = [{ kind: "user", turn: 1, text: "old", attachments: [], ts_ms: 1000 }];
    store.add("t1", { text: "latest", matchText: "latest", serverEntries: server, turn: 2, ts_ms: 10_000 });

    const m1 = store.merge("t1", server);
    const m2 = store.merge("t1", server);
    expect(m1).toBe(m2);
    expect(m1).toHaveLength(2);

    // Simulate MAX_ENTRIES truncation leaving fewer user entries than baselineUserCount (1).
    const capped: any[] = [{ kind: "assistant", turn: 50, text: "reply", ts_ms: 9900 }];
    store.reconcile("t1", capped);
    expect(store.size("t1")).toBe(1);
    const cappedWithMatch = [{ kind: "user", turn: 51, text: "latest", attachments: [], ts_ms: 10_100 }];
    store.reconcile("t1", cappedWithMatch);
    expect(store.size("t1")).toBe(0);
  });
});

describe("Peek PTY optimistic echo integration", () => {
  test("renders user message immediately before h2 send resolves and survives in-flight reloadTranscript", async () => {
    const sendGate = deferred<{ code: number; stdout: string; stderr: string }>();
    const readGate = deferred<{ code: number; stdout: string; stderr: string }>();
    let readCount = 0;

    const { inst, cx } = await loadPeekHarness({
      h2: async (args: string[]) => {
        if (args[0] === "send") return sendGate.promise;
        if (args[0] === "read") {
          readCount += 1;
          if (readCount === 1) return readGate.promise;
          return {
            code: 0,
            stdout: JSON.stringify({
              how: "transcript",
              entries: [
                { kind: "user", turn: 1, text: "first", attachments: [], ts_ms: 1000 },
                { kind: "user", turn: 2, text: "hello cli", attachments: [], ts_ms: Date.now() },
              ],
            }),
            stderr: "",
          };
        }
        return { code: 0, stdout: "{}", stderr: "" };
      },
    });

    inst.entries = [{ kind: "user", turn: 1, text: "first", attachments: [], ts_ms: 1000 }];
    inst.loadedOnce = true;

    // Start an in-flight transcript poll returning stale pre-send entries.
    const inFlightRead = inst.reloadTranscript(cx);

    // Submit message while both h2 send and the old read are pending.
    inst.input.set_value("hello cli");
    const sendPromise = inst.sendPrompt(false);

    // Must appear immediately before send resolves.
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["first", "hello cli"]);
    expect(cx.notifyCount).toBeGreaterThan(0);

    // Stale in-flight read resolves: optimistic echo must survive.
    readGate.resolve({
      code: 0,
      stdout: JSON.stringify({
        how: "transcript",
        entries: [{ kind: "user", turn: 1, text: "first", attachments: [], ts_ms: 1000 }],
      }),
      stderr: "",
    });
    await inFlightRead;
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["first", "hello cli"]);

    // Send resolves, followed by a fresh reload returning the real entry: no duplicate!
    sendGate.resolve({ code: 0, stdout: "{}", stderr: "" });
    await sendPromise;
    await inst.reloadTranscript(cx);
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["first", "hello cli"]);
    expect(inst.ptyEcho.size("t1")).toBe(0);
  });

  test("preserves optimistic echo with attachments and rolls back on send failure", async () => {
    const failGate = deferred<{ code: number; stdout: string; stderr: string }>();
    const { inst } = await loadPeekHarness({
      h2: async (args: string[]) => (args[0] === "send" ? failGate.promise : { code: 0, stdout: "{}", stderr: "" }),
    });
    inst.entries = [];
    inst.loadedOnce = true;
    inst.input.set_value("look at this");
    inst.draftAttachments = [
      { kind: "image", path: "/tmp/shot.png", name: "shot.png", mimeType: "image/png", bytes: 420 },
    ];

    const sendPromise = inst.sendPrompt(false);
    const during = userBodies(inst);
    expect(during).toHaveLength(1);
    expect(during[0].body).toBe("look at this");
    expect(during[0].attachments).toHaveLength(1);
    expect(during[0].attachments[0].name).toBe("shot.png");

    failGate.resolve({ code: 1, stdout: "", stderr: "blocked" });
    await sendPromise;

    expect(userBodies(inst)).toEqual([]);
    expect(inst.input.value()).toBe("look at this");
    expect(inst.draftAttachments).toHaveLength(1);
  });

  test("isolates echoes across terminal switches and cleans up on /clear", async () => {
    const sendGate = deferred<{ code: number; stdout: string; stderr: string }>();
    const { inst, state } = await loadPeekHarness({
      h2: async (args: string[]) => {
        if (args[0] === "send" && args.includes("t1") && args.includes("task for t1")) return sendGate.promise;
        return { code: 0, stdout: JSON.stringify({ how: "transcript", entries: [] }), stderr: "" };
      },
    });
    inst.entries = [{ kind: "user", turn: 1, text: "old t1", attachments: [], ts_ms: 1000 }];
    inst.loadedOnce = true;

    // Submit on t1 while send is in flight.
    inst.input.set_value("task for t1");
    const sendPromise = inst.sendPrompt(false);
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["old t1", "task for t1"]);

    // Switch to t2: t1 echo must never leak into t2.
    inst.saveTerminalViewState("t1");
    state.propsVal = { ...state.propsVal, terminal: "t2" };
    state.panesVal = [{ pane: "p1", tab: "tab1", terminal: "t2", structured: true, focused: true }];
    inst.entries = [{ kind: "user", turn: 1, text: "t2 msg", attachments: [], ts_ms: 2000 }];
    inst.loadedTerminal = "t2";
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["t2 msg"]);

    // Send fails while viewing t2: t1 echo is dropped without overwriting t2 composer.
    inst.input.set_value("draft in t2");
    sendGate.resolve({ code: 1, stdout: "", stderr: "failed" });
    await sendPromise;
    expect(inst.input.value()).toBe("draft in t2");
    expect(inst.ptyEcho.size("t1")).toBe(0);

    // Switch back to t1 and test /clear removes lingering echoes without adding a /clear bubble.
    state.propsVal = { ...state.propsVal, terminal: "t1" };
    state.panesVal = [{ pane: "p1", tab: "tab1", terminal: "t1", structured: true, focused: true }];
    inst.loadedTerminal = "t1";
    inst.restoreTerminalViewState("t1");
    inst.ptyEcho.add("t1", { text: "pending before clear", matchText: "pending before clear", serverEntries: inst.entries, turn: 2 });
    expect(inst.ptyEcho.size("t1")).toBe(1);

    inst.input.set_value("/clear");
    await inst.sendPrompt(false);
    expect(inst.ptyEcho.size("t1")).toBe(0);
    expect(userBodies(inst)).toEqual([]);
  });

  test("preserves ACP mode behavior without creating PTY optimistic echoes", async () => {
    const sendGate = deferred<{ code: number; stdout: string; stderr: string }>();
    const { inst } = await loadPeekHarness({
      props: { terminal: "a1", acp: true, pty: false, tab: true, pane: "p1" },
      terminals: [{ address: "a1", acp: true, state: "live", status: "working", turn: 1, cwd: "/repo" }],
      panes: [{ pane: "p1", tab: "tab1", terminal: "a1", acp: true, focused: true }],
      h2: async (args: string[]) => (args[0] === "send" ? sendGate.promise : { code: 0, stdout: "{}", stderr: "" }),
    });
    inst.entries = [{ kind: "user", turn: 1, text: "acp initial", attachments: [], ts_ms: 1000 }];
    inst.loadedOnce = true;

    inst.input.set_value("queued acp msg");
    const p = inst.sendPrompt(false);
    expect(inst.ptyEcho.size("a1")).toBe(0);
    expect(userBodies(inst).map((u: any) => u.body)).toEqual(["acp initial"]);

    sendGate.resolve({ code: 0, stdout: "{}", stderr: "" });
    await p;
    expect(inst.ptyEcho.size("a1")).toBe(0);
  });

  test("displays terminal-originated user images (text+image and image-only) and deduplicates optimistic echoes", async () => {
    const { inst } = await loadPeekHarness({
      props: { terminal: "t1", acp: true, pty: true, tab: true, pane: "p1" },
      terminals: [{ address: "t1", acp: false, state: "live", status: "idle", turn: 2, cwd: "/repo", program: { key: "claude", agent: true } }],
      panes: [{ pane: "p1", tab: "tab1", terminal: "t1", structured: true, focused: true }],
    });

    // Simulate Core transcript entries carrying terminal-pasted images (staged to transcript-media).
    inst.entries = [
      {
        kind: "user",
        turn: 1,
        text: "look at this bug",
        attachments: [{ kind: "image", mime_type: "image/png", name: "img-abc.png", path: "/state/transcript-media/img-abc.png", bytes: 2048 }],
        ts_ms: 10_000,
      },
      {
        kind: "user",
        turn: 2,
        text: "",
        attachments: [{ kind: "image", mime_type: "image/png", name: "img-only.png", path: "/state/transcript-media/img-only.png", bytes: 1024 }],
        ts_ms: 11_000,
      },
    ];
    inst.loadedOnce = true;

    const conv = inst.getConversationItems(inst.term(), inst.status(), inst.isPtyMode());
    const userItems = conv.items.filter((it: any) => it.kind === "user");
    expect(userItems).toHaveLength(2);
    expect(userItems[0].body).toBe("look at this bug");
    expect(userItems[0].attachments).toHaveLength(1);
    expect(userItems[0].attachments[0].path).toBe("/state/transcript-media/img-abc.png");
    expect(userItems[1].body).toBe("");
    expect(userItems[1].attachments).toHaveLength(1);
    expect(userItems[1].attachments[0].path).toBe("/state/transcript-media/img-only.png");
    expect(userItems[1].foldSummary).toBe("[1 attachment]");

    // Optimistic image-only echo from composer reconciles cleanly against staged transcript image.
    inst.ptyEcho.add("t1", {
      text: "",
      matchText: "",
      attachments: [{ kind: "image", name: "clip.png", path: "/tmp/clip.png", mimeType: "image/png", bytes: 1024 }],
      serverEntries: inst.entries,
      turn: 3,
      ts_ms: 12_000,
    });
    const nextEntries = [
      ...inst.entries,
      {
        kind: "user",
        turn: 3,
        text: "",
        attachments: [{ kind: "image", mime_type: "image/png", name: "img-clip.png", path: "/state/transcript-media/img-clip.png", bytes: 1024 }],
        ts_ms: 12_100,
      },
    ];
    inst.ptyEcho.reconcile("t1", nextEntries);
    expect(inst.ptyEcho.size("t1")).toBe(0);
  });
});
