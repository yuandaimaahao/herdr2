import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { parsePairSlashCommand } from "../defaults/mods/peek/acp_model.js";
import { createPtyEchoStore } from "../defaults/mods/peek/pty_echo.js";
import { manualPairHint } from "../defaults/shared/pair.js";
import * as eventProjection from "../defaults/mods/peek/event_projection.js";
import * as markdownHelpers from "../defaults/mods/peek/markdown_helpers.js";
import { fastTextDigest } from "../defaults/mods/peek/markdown_helpers.js";

// Focused harness for the peek render-overhead slice: loads main.js with the
// same sandbox as peek_scroll_state.test.ts and adds knob-controlled
// settings/theme so caching invalidation can be exercised.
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
    theme: () => overrides.themeVal ?? { foreground: "#fff", background: "#000", surface: "#111", border: "#222", muted: "#888", dim: "#666", raised: "#1a1a1a", hover: "#222" },
    settings: () => overrides.settingsVal ?? { language: "en", dark: true },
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
    mainSrc,
  };
}

describe("peek render overhead (slice 3)", () => {
  test("transcript rows carry no hover state: rendering them never calls cx.notify()", async () => {
    const { inst, cx, mainSrc } = await loadPeekClass();
    // The JS hover-state machinery must be gone entirely: no hoveredRows map,
    // so pointer sweeps and scrolling past rows cannot notify.
    expect(mainSrc.includes("hoveredRows")).toBe(false);

    const theme = { foreground: "#fff", background: "#000", surface: "#111", border: "#222", muted: "#888", dim: "#666", raised: "#1a1a1a", hover: "#222" };
    cx.notifyCount = 0;
    inst.renderUserItem(theme, { id: "u1", kind: "user", body: "hello world", ts_ms: 0, turn: 1 }, "t1");
    inst.renderAssistantItem(theme, { id: "a1", kind: "assistant", text: "answer", blocks: [{ type: "text", text: "answer" }], turn: 1, ts_ms: 0 }, "JetBrains Mono");
    inst.renderActivityGroup(theme, { id: "g1", kind: "activity_group", steps: [{ kind: "tool_call", id: "s1", title: "run" }], ts_ms: 0 }, "JetBrains Mono");
    expect(cx.notifyCount).toBe(0);

    // Long assistant reply with a wrapped code block exercises the chunked
    // wrapped-code path; still zero notifies.
    const code = Array.from({ length: 120 }, (_, i) => `line ${i}`).join("\n");
    cx.notifyCount = 0;
    inst.wrappedCodes["a2-code-0"] = true;
    inst.renderAssistantItem(theme, { id: "a2", kind: "assistant", text: code, blocks: [{ type: "code", lang: "ts", code }], turn: 1, ts_ms: 0 }, "JetBrains Mono");
    expect(cx.notifyCount).toBe(0);
  });

  test("mdOptions is memoized on identical inputs and rebuilt on theme/cwd/locale change", async () => {
    let settingsVal: any = { language: "en", dark: true };
    let themeVal: any = { foreground: "#fff", muted: "#888", accent: "#39f", selection: "#246", code_bg: "#0b0b0b", popover: "#111", surface: "#111", raised: "#1a1a1a", border: "#222" };
    const { inst } = await loadPeekClass({
      env: {
        settings: () => settingsVal,
        theme: () => themeVal,
      },
    });

    const first = inst.mdOptions(inst.term() ? themeVal : themeVal, "/repo");
    expect(first.root_dir).toBe("/repo");
    expect(first.code_block_copy).toBe(true);
    expect(Object.isFrozen(first)).toBe(false);

    // Identical inputs: same cached object reference, not a rebuild.
    expect(Object.is(inst.mdOptions(themeVal, "/repo"), first)).toBe(true);

    // A new theme object with identical color values must still hit the cache
    // (key is by color values, not object identity).
    expect(Object.is(inst.mdOptions({ ...themeVal }, "/repo"), first)).toBe(true);

    // Any input that affects the options invalidates the cache.
    expect(Object.is(inst.mdOptions({ ...themeVal, foreground: "#eee" }, "/repo"), first)).toBe(false);
    expect(Object.is(inst.mdOptions(themeVal, "/other"), first)).toBe(false);
    settingsVal = { ...settingsVal, dark: false };
    expect(Object.is(inst.mdOptions(themeVal, "/repo"), first)).toBe(false);
    const dark = inst.mdOptions(themeVal, "/repo");
    expect(dark.dark).toBe(false);
    settingsVal = { ...settingsVal, language: "zh-CN" };
    const zh = inst.mdOptions(themeVal, "/repo");
    expect(Object.is(zh, dark)).toBe(false);
    expect(zh.code_copy_label).toBe("复制");
    // Identical inputs after the locale flip hit the new cache entry.
    expect(Object.is(inst.mdOptions(themeVal, "/repo"), zh)).toBe(true);
  });

  test("withoutCodeBlockCopy memoizes its derived object per mdOptions input", async () => {
    const { inst, mainSrc } = await loadPeekClass();
    const themeVal: any = { foreground: "#fff", muted: "#888", accent: "#39f", selection: "#246", code_bg: "#0b0b0b", popover: "#111", surface: "#111", raised: "#1a1a1a", border: "#222" };

    // The helper is module-private in main.js; extract it verbatim (with its
    // WeakMap cache) and bind a mock capability probe.
    const snippet = mainSrc.match(
      /\/\/ HERDR: derived markdown options are memoized[\s\S]*?function withoutCodeBlockCopy\(mdOpts\) \{[\s\S]*?\n\}/,
    );
    expect(snippet).toBeTruthy();
    const without = new Function(
      "supportsCodeBlockCopy",
      `${snippet![0]}\nreturn withoutCodeBlockCopy;`,
    )(() => true) as (mdOpts: any) => any;

    const opts = inst.mdOptions(themeVal, "/repo");
    const derived1 = without(opts);
    expect(derived1).not.toBe(opts);
    expect(derived1.code_block_copy).toBe(false);
    expect(derived1.foreground).toBe(themeVal.foreground);
    // Same input object (the cached mdOptions result) -> same derived object.
    const derived2 = without(opts);
    expect(Object.is(derived1, derived2)).toBe(true);
    // A different input object gets its own derived object.
    const derived3 = without({ ...opts });
    expect(Object.is(derived1, derived3)).toBe(false);
  });

  test("prepared markdown cache is LRU with 512 capacity and refresh-on-hit", async () => {
    const fg = "#lru-probe";
    const keyOf = (text: string) => `${fg}|14|${markdownHelpers.fastTextDigest(text)}`;
    const present = (text: string) =>
      markdownHelpers._preparedMarkdownCacheInfo().keys.includes(keyOf(text));

    // Storm: flush everything pre-existing (earlier tests share this module
    // cache) so the window below is fully controlled. 600 inserts against a
    // 512-capacity cache guarantee a clean slate.
    for (let i = 0; i < 600; i++) {
      markdownHelpers.prepareMarkdownWithMath(`lru storm ${i}`, fg, 14);
    }
    expect(present("lru storm 0")).toBe(false);
    expect(markdownHelpers._preparedMarkdownCacheInfo().size).toBeLessThanOrEqual(512);

    // Fill exactly one full window of controlled entries: the storm's tail is
    // evicted slot by slot.
    for (let i = 0; i < 512; i++) {
      markdownHelpers.prepareMarkdownWithMath(`lru slot ${i}`, fg, 14);
    }
    const info = markdownHelpers._preparedMarkdownCacheInfo();
    expect(info.capacity).toBe(512);
    expect(info.size).toBeLessThanOrEqual(512);
    expect(present("lru storm 599")).toBe(false);
    expect(present("lru slot 0")).toBe(true);
    expect(present("lru slot 511")).toBe(true);

    // Refresh the oldest entry, then push exactly one more through: a
    // refresh-on-hit LRU evicts the recency front (slot 1) and keeps the
    // refreshed slot 0; an insertion-order FIFO would evict slot 0.
    markdownHelpers.prepareMarkdownWithMath("lru slot 0", fg, 14);
    markdownHelpers.prepareMarkdownWithMath("lru push", fg, 14);
    expect(present("lru slot 0")).toBe(true);
    expect(present("lru slot 1")).toBe(false);
    expect(present("lru push")).toBe(true);
    expect(markdownHelpers._preparedMarkdownCacheInfo().size).toBeLessThanOrEqual(512);
  });
});
