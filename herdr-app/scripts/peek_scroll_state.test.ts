import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { parsePairSlashCommand } from "../defaults/mods/peek/acp_model.js";
import { createPtyEchoStore } from "../defaults/mods/peek/pty_echo.js";
import { manualPairHint } from "../defaults/shared/pair.js";
import * as eventProjection from "../defaults/mods/peek/event_projection.js";
import * as markdownHelpers from "../defaults/mods/peek/markdown_helpers.js";

async function loadPeekClass(overrides: Record<string, any> = {}) {
  const peekDir = resolve(import.meta.dir, "../defaults/mods/peek");
  const mainSrc = await readFile(resolve(peekDir, "main.js"), "utf8");
  const stripped = mainSrc
    .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
    .replace(/^export\s+default\s+class\s+Peek\b/m, "class Peek");

  let scrollOffset = { x: 0, y: 0 };
  let scrollMax = { x: 0, y: 2000 };
  let stickToBottom = false;
  let scrollListeners: Array<(e: any, cx: any) => void> = [];
  const scrollCalls: string[] = [];

  const mockScrollHandle = {
    offset: () => ({ ...scrollOffset }),
    max_offset: () => ({ ...scrollMax }),
    set_offset: (x: number, y: number) => {
      scrollCalls.push(`set_offset:${x},${y}`);
      scrollOffset = { x, y };
      stickToBottom = false;
    },
    set_stick_to_bottom: (v: boolean) => {
      scrollCalls.push(`set_stick_to_bottom:${v}`);
      stickToBottom = Boolean(v);
    },
    is_stick_to_bottom: () => stickToBottom,
    scroll_to_bottom: () => {
      scrollCalls.push("scroll_to_bottom");
      scrollOffset = { x: scrollOffset.x, y: -scrollMax.y };
    },
    scroll_to_item: (idx: number) => {
      scrollCalls.push(`scroll_to_item:${idx}`);
    },
    on_scroll: (fn: ((e: any, cx: any) => void) | null) => {
      scrollListeners = fn ? [fn] : [];
      return true;
    },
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

  const timers: Array<{ ms: number; fn: (cx: any) => void }> = [];
  const state = {
    propsVal: overrides.props ?? { terminal: "t1", acp: true, pty: true, tab: true, pane: "p1" },
    terminalsVal: overrides.terminals ?? [
      { address: "t1", state: "live", status: "idle", turn: 1, labels: { "herdr.view": "peek" } },
    ],
    agentsVal: overrides.agents ?? [],
    panesVal: overrides.panes ?? [{ pane: "p1", tab: "tab1", terminal: "t1", structured: true, focused: true }],
    spacesVal: overrides.spaces ?? [],
    focusedVal: overrides.focused ?? { space: "s1", tab: "tab1", pane: "p1", terminal: "t1" },
    sharedMap: new Map<string, any>(Object.entries(overrides.shared ?? {})),
    checkingVal: overrides.checking ?? false,
  };

  const makeInputState = () => {
    let val = "";
    return {
      value: () => val,
      set_value: (v: string) => { val = String(v ?? ""); },
      set_auto_grow: () => {},
      set_submit_on_enter: () => {},
      set_before_key: () => {},
      on: () => {},
      focus: () => {},
    };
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
    checking: () => state.checkingVal,
    h2: async () => ({ code: 0, stdout: "{}", stderr: "" }),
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
    buildConversationItems: (entries: any[]) =>
      entries.map((e, idx) => ({ id: e.id ?? `it-${idx}`, kind: e.kind ?? "assistant", text: e.text ?? "", blocks: [{ type: "text", text: e.text ?? "" }], turn: e.turn ?? 1 })),
    buildPtySessionBadges: () => [],
    summarizeActivityGroup: () => "",
    toolIconPath: () => "",
    isQuestionTool: () => false,
    formatTime: () => "",
    shortenPath: (p: string) => p ?? "",
    normalizeConfigOptions: () => [],
    filterConfigChoices: () => [],
    normalizeInboxItems: () => [],
    parseToolDetail: () => ({}),
    resolveEffortVisual: () => null,
    resolvePeerAddress: (a: string) => a,
    isImageAttachment: () => false,
    formatAttachmentBytes: () => "",
    attachmentDisplayName: (a: any) => a?.name ?? "",
    extractTurnFilePatch: () => null,
    resolveChangedFilePath: (p: string) => p,
    isAbsoluteFilePath: () => false,
    extractTranscriptPromptHistory: () => [],
    mergePromptHistory: () => [],
    stepPromptHistory: () => ({ index: -1, value: "" }),
    isCodexAgentRecord: () => false,
    normalizeAvailableCommands: () => [],
    detectComposerTrigger: () => null,
    buildCompletionItems: () => [],
    applyComposerCompletion: () => ({ value: "" }),
    parseTaskSlashCommand: () => null,
    parsePairSlashCommand,
    manualPairHint,
    supportsPairMain: () => false,
    resolveAcpAuthErrorAction: () => null,
    normalizePendingQuestion: () => null,
    createQuestionDraft: () => null,
    getQuestionFocusIndex: () => 0,
    stepQuestionFocus: () => 0,
    buildQuestionSubmission: () => null,
    linkifyFilePaths: (s: string) => s,
    resolveLinkPaths: (s: string) => s,
    parseClickableFileLink: () => null,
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

  const argNames = Object.keys(env);
  const argVals = Object.values(env);
  const factory = new Function(...argNames, `${stripped}\nreturn Peek;`);
  const Peek = factory(...argVals);

  const cx = {
    notifyCount: 0,
    notify() { this.notifyCount += 1; },
    focus_handle: () => ({ focus: () => {} }),
    spawn: () => {},
    timer: {
      every: (ms: number, fn: (c: any) => void) => { timers.push({ ms, fn }); },
      after: () => ({}),
    },
  };

  const inst = new Peek();
  inst.init(state.propsVal, cx);

  return {
    inst,
    cx,
    state,
    timers,
    scrollCalls,
    setScroll(offsetY: number, maxY: number, sticky?: boolean) {
      scrollOffset = { x: 0, y: offsetY };
      scrollMax = { x: 0, y: maxY };
      if (typeof sticky === "boolean") stickToBottom = sticky;
    },
    getStickToBottom: () => stickToBottom,
    getScrollOffset: () => ({ ...scrollOffset }),
    fireOnScroll() {
      for (const fn of scrollListeners) fn({}, cx);
    },
  };
}

test("manual CLI /pair commands show New Agent guidance instead of recommending another bind", async () => {
  let bound = false;
  const notices: string[] = [];
  const { inst } = await loadPeekClass({ env: {
    supportsPairMain: () => true,
    settings: () => ({ language: "zh-CN" }),
    h2: async (args: string[]) => args[1] === "status"
      ? { code: 0, stdout: JSON.stringify({ bound, manualCliMain: true }) }
      : { code: 1, stderr: JSON.stringify({ error: { kind: "manual_cli_main", message: "CLI error" } }) },
    notify: (note: any) => notices.push(note.body),
  } });
  inst.input.set_value("/pair codex");
  await inst.sendPrompt(false);
  expect(inst.error).toContain("新建智能体或终端");
  for (bound of [false, true]) {
    inst.input.set_value("/pair status");
    await inst.sendPrompt(false);
    expect(notices.pop()).toContain("新建智能体或终端");
  }
});

describe("peek conversation view scroll preservation and warm retention", () => {
  test("syncAutoFollowFromScroll does not falsely re-enable autoFollow during remount layout shrink", async () => {
    const h = await loadPeekClass();
    h.inst.autoFollow = false;
    h.setScroll(-400, 2000, false);
    h.scrollCalls.length = 0;

    // Simulate remount frame where >4KB markdown shrinks max_offset to 200 and clamps offset to -200.
    h.setScroll(-200, 200, false);
    h.inst.syncAutoFollowFromScroll();

    expect(h.inst.autoFollow).toBe(false);
    expect(h.getStickToBottom()).toBe(false);
    expect(h.scrollCalls).toEqual([]);
  });

  test("handleTranscriptScroll re-enables autoFollow only on downward user scroll to bottom", async () => {
    const h = await loadPeekClass();
    h.inst.autoFollow = false;
    h.setScroll(-400, 2000, false);
    h.fireOnScroll();
    expect(h.inst.autoFollow).toBe(false);

    // Content shrinks without downward scroll (offset becomes -200, which is > -400): must NOT re-enable.
    h.setScroll(-200, 200, false);
    h.fireOnScroll();
    expect(h.inst.autoFollow).toBe(false);
    expect(h.getStickToBottom()).toBe(false);

    // User actually scrolls downward to the bottom (-200 -> -2000 with max=2000): re-enables autoFollow.
    h.setScroll(-2000, 2000, false);
    h.fireOnScroll();
    expect(h.inst.autoFollow).toBe(true);
    expect(h.getStickToBottom()).toBe(true);
  });

  test("hidden peek tab and toggled-to-terminal #peek pause background polling", async () => {
    const h = await loadPeekClass();
    let reloadCount = 0;
    h.inst.scheduleReload = () => { reloadCount += 1; };
    h.inst.loadedOnce = true;

    const ptyTimer = h.timers.find((t) => t.ms === 1200);
    expect(ptyTimer).toBeDefined();

    // Visible in peek view on active tab -> polls on busy/tick.
    h.state.terminalsVal[0].status = "working";
    ptyTimer!.fn(h.cx);
    expect(reloadCount).toBe(1);
    expect(h.inst._wasHidden).toBe(false);

    // Toggle to raw terminal view -> pauses polling and marks _wasHidden.
    h.state.terminalsVal[0].labels["herdr.view"] = "";
    ptyTimer!.fn(h.cx);
    expect(reloadCount).toBe(1);
    expect(h.inst._wasHidden).toBe(true);

    // Restore peek view on another background tab -> still paused.
    h.state.terminalsVal[0].labels["herdr.view"] = "peek";
    h.state.focusedVal = { space: "s1", tab: "tab2", pane: "p2", terminal: "t2" };
    h.inst._wasHidden = false;
    ptyTimer!.fn(h.cx);
    expect(reloadCount).toBe(1);
    expect(h.inst._wasHidden).toBe(true);

    // Return to active tab -> resumes polling.
    h.state.focusedVal = { space: "s1", tab: "tab1", pane: "p1", terminal: "t1" };
    ptyTimer!.fn(h.cx);
    expect(reloadCount).toBe(2);
  });

  test("side-chat terminal switch caches and restores transcript + mid-scroll offset without reload flash", async () => {
    const h = await loadPeekClass({
      props: { sidePanel: true },
      terminals: [
        { address: "a1", state: "live", acp: true, status: "idle", turn: 2, lineage: { kind: "side-chat", parent: "t0" } },
        { address: "a2", state: "live", acp: true, status: "idle", turn: 1, lineage: { kind: "side-chat", parent: "t0" } },
      ],
      panes: [{ pane: "p0", tab: "tab0", terminal: "t0", focused: true }],
      shared: { "side-chat.active": "a1" },
    });
    h.inst.scheduleReload = () => {};

    // Populate a1 state and scroll to middle (-650).
    h.inst.loadedTerminal = "a1";
    h.inst.entries = [{ id: "m1", kind: "assistant", text: "Answer 1", turn: 1 }];
    h.inst.loadedOnce = true;
    h.inst.autoFollow = false;
    h.inst.visibleItemLimit = 120;
    h.setScroll(-650, 2000, false);

    // Switch side-chat to a2.
    h.state.sharedMap.set("side-chat.active", "a2");
    h.inst.render(h.cx);
    expect(h.inst.loadedTerminal).toBe("a2");
    expect(h.inst.loadedOnce).toBe(false);

    // Switch back to a1 -> synchronously restored with exact scroll offset and no loading state.
    h.scrollCalls.length = 0;
    h.state.sharedMap.set("side-chat.active", "a1");
    h.inst.render(h.cx);
    expect(h.inst.loadedTerminal).toBe("a1");
    expect(h.inst.loadedOnce).toBe(true);
    expect(h.inst.entries).toHaveLength(1);
    expect(h.inst.visibleItemLimit).toBe(120);
    expect(h.inst.autoFollow).toBe(false);
    expect(h.getStickToBottom()).toBe(false);
    expect(h.getScrollOffset().y).toBe(-650);
    expect(h.scrollCalls).toContain("set_offset:0,-650");
    expect(h.scrollCalls).not.toContain("scroll_to_bottom");
  });

  test("normal checkpoint_seq or other-terminal rollback does not yank scrolled-up reader to bottom", async () => {
    const h = await loadPeekClass({
      props: { terminal: "a1", acp: true, tab: true, pane: "p1" },
      terminals: [{ address: "a1", state: "live", acp: true, status: "idle", turn: 2, checkpoint_seq: 2, foreground: { pid: 100 } }],
      panes: [{ pane: "p1", tab: "tab1", terminal: "a1", acp: true, focused: true }],
    });
    h.inst.scheduleReload = () => {};
    h.inst.entries = [{ id: "m1", kind: "assistant", text: "Hello", turn: 1 }];
    h.inst.loadedOnce = true;

    // Initial render establishes baseline ckptEpoch / lastRollbackSync.
    h.inst.render(h.cx);
    h.inst.autoFollow = false;
    h.setScroll(-320, 1500, false);
    h.scrollCalls.length = 0;

    // Next turn increments checkpoint_seq & foreground.pid, plus another terminal rolls back.
    h.state.terminalsVal[0].checkpoint_seq = 3;
    h.state.terminalsVal[0].foreground = { pid: 101 };
    h.state.sharedMap.set("checkpoint.sync", "a99:1:12345");
    h.inst.render(h.cx);

    expect(h.inst.autoFollow).toBe(false);
    expect(h.getStickToBottom()).toBe(false);
    expect(h.scrollCalls).not.toContain("scroll_to_bottom");

    // Explicit rollback targeting THIS terminal (a1) DOES follow bottom.
    h.state.sharedMap.set("checkpoint.sync", "a1:1:12346");
    h.inst.render(h.cx);
    expect(h.inst.autoFollow).toBe(true);
    expect(h.getStickToBottom()).toBe(true);
  });

  test("sending /clear in PTY conversation view clears local transcript, context usage, and renders empty agent state", async () => {
    const h2Calls: string[][] = [];
    const h = await loadPeekClass({
      props: { terminal: "t1", acp: true, pty: true, tab: true, pane: "p1" },
      terminals: [
        { address: "t1", state: "live", status: null, turn: 3, labels: { "herdr.view": "peek" }, cwd: "/repo" },
      ],
      panes: [{ pane: "p1", tab: "tab1", terminal: "t1", structured: true, focused: true }],
    });
    let reloadCount = 0;
    h.inst.scheduleReload = () => { reloadCount += 1; };
    const origRunH2 = h.inst.runH2.bind(h.inst);
    h.inst.runH2 = async (args: string[], opts?: any) => {
      h2Calls.push(args);
      return origRunH2(args, opts);
    };

    // Populate existing conversation state before /clear.
    h.inst.entries = [
      { id: "u1", kind: "user", text: "Old prompt", turn: 1 },
      { id: "a1", kind: "assistant", text: "Old answer", turn: 1 },
    ];
    h.inst.fallbackText = "stale screen";
    h.inst.lastReadStdout = "digest-old";
    h.inst.sessionMeta = {
      provider: "claude",
      session_id: "old-sid",
      model: "claude-sonnet-4-6",
      context_usage: { used: 42000, size: 200000 },
    };
    h.inst.checkpoints = [{ turn: 1, files: [] }];
    h.inst.loadedOnce = true;

    h.inst.input.set_value("/clear");
    await h.inst.sendPrompt(false);

    expect(h2Calls).toEqual([["send", "--json", "--", "t1", "/clear"]]);
    expect(h.inst.entries).toEqual([]);
    expect(h.inst.fallbackText).toBe("");
    expect(h.inst.lastReadStdout).toBe("");
    expect(h.inst.checkpoints).toEqual([]);
    expect(h.inst.sessionMeta?.provider).toBe("claude");
    expect(h.inst.sessionMeta?.context_usage).toBeNull();
    expect(h.inst._ptyClearedTerminal).toBe("t1");
    expect(reloadCount).toBe(1);

    // Even before the `turn: 0` event arrives, `getConversationItems` treats turn as 0
    // and marks `isAgent: true` via `sessionMeta.provider`.
    const conv = h.inst.getConversationItems(h.state.terminalsVal[0], null, true);
    expect(conv.visibleItems).toEqual([]);
    expect(conv.turn).toBe(0);
    expect(conv.isAgent).toBe(true);
  });
});


describe("peek getCachedMermaid native host preference", () => {
  const source = "flowchart LR\n  A --> B";
  const palette = { foreground: "#fff", background: "#000", surface: "#111", border: "#222", muted: "#888", accent: "#f00" };

  test("prefers native renderMermaid and keeps native failures without JS fallback", async () => {
    const nativeCalls: any[] = [];
    let jsCalls = 0;
    const native = { ok: true, kind: "flowchart", label: "Native", width: 123, height: 45, svg: "<svg >", dataUrl: "data:image/svg+xml,native" };
    const h = await loadPeekClass({ env: {
      renderMermaid: (src: string, options: any) => { nativeCalls.push([src, options]); return native; },
      renderMermaidSvg: () => { jsCalls += 1; return { ok: true, kind: "js" }; },
    } });
    expect(h.inst.getCachedMermaid(source, palette, 1.5)).toBe(native);
    expect(jsCalls).toBe(0);
    expect(nativeCalls).toHaveLength(1);
    expect(nativeCalls[0][0]).toBe(source);
    expect(nativeCalls[0][1].scale).toBe(1.5);
    expect(nativeCalls[0][1].theme).toMatchObject({ dark: true, background: "#111", foreground: "#fff", accent: "#f00" });
    expect(h.inst.getCachedMermaid(source, palette, 1.5)).toBe(native);
    expect(nativeCalls).toHaveLength(1);

    let failureJsCalls = 0;
    const failure = { ok: false, kind: "flowchart", label: "Flowchart", error: "bad", width: 0, height: 0, svg: "", dataUrl: "" };
    const hFail = await loadPeekClass({ env: {
      renderMermaid: () => failure,
      renderMermaidSvg: () => { failureJsCalls += 1; return { ok: true, kind: "js" }; },
    } });
    expect(hFail.inst.getCachedMermaid(source, palette)).toBe(failure);
    expect(failureJsCalls).toBe(0);
  });

  test("falls back to JS renderMermaidSvg when native host function is absent or throws", async () => {
    let jsCalls = 0;
    const jsResult = { ok: true, kind: "js" };
    const hAbsent = await loadPeekClass({ env: {
      renderMermaidSvg: () => { jsCalls += 1; return jsResult; },
    } });
    expect(hAbsent.inst.getCachedMermaid(source, palette)).toBe(jsResult);
    expect(jsCalls).toBe(1);

    let throwFallbackCalls = 0;
    const thrownResult = { ok: true, kind: "js-throw-fallback" };
    const hThrow = await loadPeekClass({ env: {
      renderMermaid: () => { throw new Error("host renderMermaid failed"); },
      renderMermaidSvg: () => { throwFallbackCalls += 1; return thrownResult; },
    } });
    expect(hThrow.inst.getCachedMermaid(source, palette)).toBe(thrownResult);
    expect(throwFallbackCalls).toBe(1);
  });
});
