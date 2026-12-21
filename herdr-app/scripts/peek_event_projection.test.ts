import { describe, expect, test } from "bun:test";
import {
  buildMessageCancelArgs,
  buildMessageInterruptArgs,
  buildMessageReadArgs,
  buildMessageSendArgs,
  cancelCoreMessage,
  classifyEventType,
  detectSequenceGap,
  interruptCoreMessage,
  parseMessageSendResult,
  projectEvents,
  projectMessageReadResult,
  readCoreArtifact,
  readEventStream,
  sendCoreMessage,
  statusForEvent,
} from "../defaults/mods/peek/event_projection.js";
import { element, findById, loadStrippedMod, textOf } from "./test_harness.ts";

function evt(overrides: Record<string, any> = {}) {
  return {
    event_id: "evt_1",
    session_id: "t1",
    source: "ui",
    kind: "message.accepted",
    seq: 1,
    message_id: "msg_1",
    payload: { status: "accepted" },
    created_at: 1_700_000_000_000,
    ...overrides,
  };
}

describe("event stream projection", () => {
  test("projects message, question, task, receipt, and artifact cards with required metadata", () => {
    const events = [
      evt({
        event_id: "evt_msg",
        seq: 1,
        kind: "message.accepted",
        payload: { status: "accepted", text: "please inspect", recipient: "t2" },
      }),
      evt({
        event_id: "evt_q",
        seq: 2,
        kind: "message.queued",
        message_id: "msg_q",
        payload: { status: "queued", message_kind: "question", question: "Which branch?", recipient: "t2" },
      }),
      evt({
        event_id: "evt_task",
        seq: 3,
        kind: "task.progress",
        message_id: null,
        task_id: "task_9",
        turn_id: "turn-2",
        payload: { status: "progress", task_version: 3, objective: "fix parser" },
      }),
      evt({
        event_id: "evt_receipt",
        seq: 4,
        kind: "message.completed",
        message_id: "msg_1",
        payload: { status: "completed" },
      }),
      evt({
        event_id: "evt_art",
        seq: 5,
        kind: "artifact.created",
        message_id: null,
        payload: { artifact_id: "artifact_7", kind: "diff", size: 42 },
      }),
    ];
    const projection = projectMessageReadResult(
      { code: 0, stdout: JSON.stringify({ session_id: "t1", events, next_seq: 5, has_gap: false }), stderr: "" },
      { afterSeq: 0, readThroughSeq: 2 },
    );
    expect(projection.ok).toBe(true);
    expect(projection.degraded).toBe(false);
    expect(projection.nextSeq).toBe(5);
    expect(projection.cards.map((c: any) => c.type)).toEqual(["message", "question", "task", "receipt", "artifact"]);
    const [msg, q, task, receipt, art] = projection.cards;
    expect(msg).toMatchObject({
      eventId: "evt_msg",
      seq: 1,
      source: "ui",
      target: "t2",
      status: "accepted",
      createdAt: 1_700_000_000_000,
      unread: false,
      bodyText: "please inspect",
    });
    expect(msg.actions).toContain("cancel");
    expect(msg.actions).not.toContain("interrupt");
    expect(q).toMatchObject({ type: "question", messageId: "msg_q", bodyText: "Which branch?" });
    expect(task).toMatchObject({
      type: "task",
      taskId: "task_9",
      turnId: "turn-2",
      taskVersion: 3,
      status: "progress",
      unread: true,
    });
    expect(receipt).toMatchObject({ type: "receipt", messageId: "msg_1", status: "completed", unread: true });
    expect(receipt.actions).toEqual([]);
    expect(art).toMatchObject({ type: "artifact", artifactId: "artifact_7", status: "created", unread: true });
    expect(art.actions).toEqual(["view_artifact"]);
    expect(projection.unreadCount).toBe(3);
    expect(projection.events).toHaveLength(5);
  });

  test("derives action affordances for cancel, interrupt, retry, and view artifact", () => {
    const cards = projectEvents(
      [
        evt({ event_id: "a", seq: 1, kind: "message.queued", payload: { status: "queued" } }),
        evt({ event_id: "b", seq: 2, kind: "turn.started", payload: { status: "started" } }),
        evt({ event_id: "c", seq: 3, kind: "message.failed", payload: { status: "failed", text: "retry me" } }),
        evt({ event_id: "d", seq: 4, kind: "artifact.created", payload: { artifact_id: "art_1" } }),
      ],
      { readThroughSeq: 4 },
    ).cards;
    expect(cards[0].actions).toEqual(["cancel"]);
    expect(cards[1].actions).toEqual(["cancel", "interrupt"]);
    expect(cards[2].actions).toEqual(["retry"]);
    expect(cards[3].actions).toEqual(["view_artifact"]);
    expect(cards[1].canContinue).toBe(true);
    expect(classifyEventType("turn.started", {})).toBe("receipt");
    expect(classifyEventType("pair.dispatched", {})).toBe("task");
    expect(statusForEvent("message.recovery_required", {})).toBe("recovery_required");
  });

  test("detects sequence gaps from response flag and computed continuity", () => {
    const gap = detectSequenceGap([evt({ seq: 1 }), evt({ seq: 4 })], 0);
    expect(gap).toEqual({ hasGap: true, gapFrom: 2, gapTo: 4, missing: 2 });
    expect(detectSequenceGap([evt({ seq: 2 }), evt({ seq: 3 })], 1).hasGap).toBe(false);
    expect(detectSequenceGap([evt({ seq: 3 })], 1)).toMatchObject({ hasGap: true, gapFrom: 2, gapTo: 3, missing: 1 });
    const projection = projectMessageReadResult(
      { code: 0, stdout: JSON.stringify({ events: [evt({ seq: 2 })], next_seq: 2, has_gap: true }), stderr: "" },
      { afterSeq: 0, readThroughSeq: 0 },
    );
    expect(projection.hasGap).toBe(true);
    expect(projection.gap.hasGap).toBe(true);
    expect(projection.cards).toHaveLength(1);
  });

  test("degrades cleanly on empty stream, invalid JSON, missing events, and command failure", () => {
    const empty = projectMessageReadResult(
      { code: 0, stdout: JSON.stringify({ session_id: "t1", events: [], next_seq: 0, has_gap: false }), stderr: "" },
    );
    expect(empty).toMatchObject({ degraded: true, reason: "empty", cards: [], hasEvents: false });

    const badJson = projectMessageReadResult("{not json");
    expect(badJson).toMatchObject({ ok: false, degraded: true, reason: "parse_error", cards: [] });

    const missing = projectMessageReadResult({ code: 0, stdout: "{}", stderr: "" });
    expect(missing).toMatchObject({ ok: false, degraded: true, reason: "parse_error" });

    const failed = projectMessageReadResult({
      code: 13,
      stdout: "",
      stderr: JSON.stringify({ error: { kind: "session_unavailable", message: "no session t1" } }),
    });
    expect(failed).toMatchObject({
      ok: false,
      degraded: true,
      reason: "command_failed",
      error: "no session t1",
    });
  });
});

describe("shared Core queue command builders and wrappers", () => {
  test("builds exact h2 message read/send/cancel/interrupt argument vectors", () => {
    expect(buildMessageReadArgs("t1", 4)).toEqual([
      "message",
      "read",
      "--session",
      "t1",
      "--after",
      "4",
      "--json",
    ]);
    const send = buildMessageSendArgs({
      session: "t1",
      sender: "ui",
      recipient: "t1",
      kind: "message.send",
      text: "hello",
      idempotencyKey: "k1",
      allowQueue: true,
    });
    expect(send).toEqual([
      "message",
      "send",
      "--session",
      "t1",
      "--sender",
      "ui",
      "--recipient",
      "t1",
      "--kind",
      "message.send",
      "--idempotency-key",
      "k1",
      "--allow-queue",
      "--json",
      "--",
      "hello",
    ]);
    expect(buildMessageCancelArgs("t1", "msg_1")).toEqual([
      "message",
      "cancel",
      "--session",
      "t1",
      "--id",
      "msg_1",
      "--json",
    ]);
    expect(buildMessageInterruptArgs("t1", "msg_1")).toEqual([
      "message",
      "interrupt",
      "--session",
      "t1",
      "--id",
      "msg_1",
      "--json",
    ]);
  });

  test("async wrappers use h2 message read/send/cancel/interrupt and degrade on failure", async () => {
    const calls: string[][] = [];
    const h2 = async (args: string[]) => {
      calls.push(args);
      if (args[0] === "message" && args[1] === "read") {
        return { code: 0, stdout: JSON.stringify({ events: [evt({ seq: 1 })], next_seq: 1, has_gap: false }), stderr: "" };
      }
      if (args[0] === "message" && args[1] === "send") {
        return {
          code: 0,
          stdout: JSON.stringify({ message: { message_id: "msg_new" }, status: "queued", duplicate: false }),
          stderr: "",
        };
      }
      if (args[0] === "message" && (args[1] === "cancel" || args[1] === "interrupt")) {
        return { code: 0, stdout: JSON.stringify({ status: "cancelled", outcome: "cancelled", command_id: "cmd_1" }), stderr: "" };
      }
      if (args[0] === "artifact") {
        return { code: 0, stdout: JSON.stringify({ artifact_id: "art_1", content: "diff --git" }), stderr: "" };
      }
      return { code: 1, stdout: "", stderr: "boom" };
    };
    const read = await readEventStream(h2, "t1", 0, 0);
    expect(read.ok).toBe(true);
    expect(read.cards).toHaveLength(1);
    const sent = await sendCoreMessage(h2, "t1", "hello", { seq: 1 });
    expect(sent).toMatchObject({ ok: true, messageId: "msg_new", status: "queued" });
    const cancelled = await cancelCoreMessage(h2, "t1", "msg_new");
    expect(cancelled).toMatchObject({ ok: true, status: "cancelled", commandId: "cmd_1" });
    const interrupted = await interruptCoreMessage(h2, "t1", "msg_new");
    expect(interrupted.ok).toBe(true);
    const artifact = await readCoreArtifact(h2, "art_1");
    expect(artifact).toMatchObject({ ok: true, data: { artifact_id: "art_1", content: "diff --git" } });
    expect(calls.map((c) => c.slice(0, 2).join(" "))).toEqual([
      "message read",
      "message send",
      "message cancel",
      "message interrupt",
      "artifact read",
    ]);

    const failing = async () => ({ code: 1, stdout: "", stderr: JSON.stringify({ error: { message: "offline" } }) });
    expect(await readEventStream(failing, "t1", 0, 0)).toMatchObject({
      ok: false,
      degraded: true,
      reason: "command_failed",
      error: "offline",
    });
    expect(await sendCoreMessage(failing, "t1", "hello")).toMatchObject({
      ok: false,
      unavailable: true,
      error: "offline",
    });
    const throwing = async () => {
      throw new Error("spawn failed");
    };
    expect(await readEventStream(throwing, "t1", 0, 0)).toMatchObject({
      ok: false,
      degraded: true,
      reason: "unavailable",
      error: "spawn failed",
    });
    expect(parseMessageSendResult({ code: 0, stdout: "{}", stderr: "" })).toMatchObject({
      ok: false,
      unavailable: true,
    });
  });
});

const runCalls: any[] = [];
const cardsMod = await loadStrippedMod(
  "../defaults/mods/peek/event_cards.js",
  ["div", "svg", "h_flex", "v_flex", "run"],
  [element, element, element, element, (...args: any[]) => runCalls.push(args)],
  ["renderEventCard", "renderEventStreamPanel", "renderEventDegradedBanner", "formatEventTime"],
);

describe("event card rendering and degraded fallback UI", () => {

  const t = {
    foreground: "#fff",
    background: "#000",
    surface: "#111",
    popover: "#111",
    raised: "#1a1a1a",
    border: "#333",
    muted: "#aaa",
    dim: "#777",
    hover: "#222",
    accent: "#3b82f6",
    blocked: "#ef4444",
    working: "#f59e0b",
  };
  const ICONS = { terminal: "t.svg", fileText: "f.svg", shield: "s.svg" };
  const tr = (en: string, zh: string) => en;
  const withAlpha = (c: string, a: string) => (typeof c === "string" && /^#[0-9a-fA-F]{6}$/.test(c) ? `${c}${a}` : c);
  const stopMouse = () => {};
  const baseCtx = { t, terminal: "t1", mono: "mono", ICONS, tr, withAlpha, stopMouse, LANE_MAX_W: 700 };

  test("renders structured cards with event id, seq, source/target, task/turn, status, time, unread, and actions", () => {
    const projection = projectEvents(
      [
        evt({
          event_id: "evt_card",
          seq: 7,
          kind: "turn.started",
          source: "ui",
          payload: { status: "started", recipient: "t2", text: "run tests" },
          task_id: "task_1",
          turn_id: "turn-3",
          created_at: 1_700_000_000_000,
        }),
      ],
      { readThroughSeq: 0 },
    );
    const actions: any[] = [];
    const view = {
      cx: { notify() {} },
      eventCardAction: (card: any, action: string) => actions.push([card.eventId, action]),
    };
    const panel = cardsMod.renderEventStreamPanel(view, { ...baseCtx, projection }).node;
    const text = textOf(panel);
    expect(text).toContain("evt_card");
    expect(text).toContain("#7");
    expect(text).toContain("started");
    expect(text).toContain("ui");
    expect(text).toContain("t2");
    expect(text).toContain("task_1");
    expect(text).toContain("turn-3");
    expect(text).toContain("Unread");
    expect(text).toContain("event_id=evt_card");
    expect(findById(panel, "event-stream-panel")).toBeTruthy();
    expect(findById(panel, "event-card-evt_card")).toBeTruthy();
    expect(findById(panel, "event-unread-evt_card")).toBeTruthy();
    expect(findById(panel, "event-stream-open-terminal")).toBeTruthy();
    const cancelBtn = findById(panel, "event-action-evt_card-cancel");
    const interruptBtn = findById(panel, "event-action-evt_card-interrupt");
    expect(cancelBtn).toBeTruthy();
    expect(interruptBtn).toBeTruthy();
    cancelBtn.click({}, view.cx);
    interruptBtn.click({}, view.cx);
    expect(actions).toEqual([
      ["evt_card", "cancel"],
      ["evt_card", "interrupt"],
    ]);
    // Opening the terminal view from the conversation header uses terminal.view.
    runCalls.length = 0;
    findById(panel, "event-stream-open-terminal").click({}, view.cx);
    expect(runCalls).toEqual([["terminal.view", { terminal: "t1", view: "terminal" }]]);
  });

  test("gap banner, mark-read, artifact view, and reload history wire to view actions", () => {
    const projection = projectMessageReadResult(
      { code: 0, stdout: JSON.stringify({ events: [evt({ seq: 3 })], next_seq: 3, has_gap: true }), stderr: "" },
      { afterSeq: 0, readThroughSeq: 0 },
    );
    const calls: any[] = [];
    const view = {
      cx: { notify() {} },
      eventArtifact: { artifactId: "art_9", kind: "diff", content: "+ok", size: 3, loading: false },
      markEventsRead: (...a: any[]) => calls.push(["read", ...a]),
      reloadEventHistory: (...a: any[]) => calls.push(["reload", ...a]),
      eventCardAction: (card: any, action: string) => calls.push(["action", card?.eventId, action]),
      closeEventArtifact: () => calls.push(["close"]),
    };
    const panel = cardsMod.renderEventStreamPanel(view, { ...baseCtx, projection }).node;
    expect(findById(panel, "event-stream-gap")).toBeTruthy();
    expect(findById(panel, "event-artifact-panel")).toBeTruthy();
    expect(findById(panel, "event-artifact-close")).toBeTruthy();
    findById(panel, "event-stream-mark-read").click({}, view.cx);
    findById(panel, "event-stream-reload-history").click({}, view.cx);
    findById(panel, "event-artifact-close").click({}, view.cx);
    expect(calls).toEqual([["read", "t1", view.cx], ["reload", view.cx], ["close"]]);

    const artifactCard = projectEvents(
      [evt({ event_id: "evt_a", seq: 1, kind: "artifact.created", payload: { artifact_id: "art_1" } })],
    ).cards[0];
    const cardNode = cardsMod.renderEventCard(view, artifactCard, baseCtx).node;
    findById(cardNode, "event-action-evt_a-view_artifact").click({}, view.cx);
    expect(calls).toContainEqual(["action", "evt_a", "view_artifact"]);
  });

  test("degraded banner explains fallback and opens terminal.view", () => {
    runCalls.length = 0;
    const view = { cx: { notify() {} } };
    const node = cardsMod.renderEventDegradedBanner(view, {
      ...baseCtx,
      reason: "parse_error",
      message: "Unexpected token",
    }).node;
    const text = textOf(node);
    expect(text).toContain("Event stream unavailable");
    expect(text).toContain("Unexpected token");
    expect(findById(node, "event-stream-degraded")).toBeTruthy();
    findById(node, "event-stream-degraded-open-terminal").click({}, view.cx);
    expect(runCalls).toEqual([["terminal.view", { terminal: "t1", view: "terminal" }]]);

    const emptyNode = cardsMod.renderEventDegradedBanner(view, {
      ...baseCtx,
      reason: "empty",
      message: null,
    }).node;
    expect(textOf(emptyNode)).toContain("Event stream is empty");
  });
});

describe("Peek conversation view shared queue integration", () => {
  test("routes send/cancel/interrupt/retry/artifact actions through h2 message commands", async () => {
    const { readFile } = await import("node:fs/promises");
    const { resolve } = await import("node:path");
    const mainSrc = await readFile(resolve(import.meta.dir, "../defaults/mods/peek/main.js"), "utf8");
    const stripped = mainSrc
      .replace(/^import\s+[\s\S]*?from\s+["'][^"']+["'];?\s*\n?/gm, "")
      .replace(/^export\s+default\s+class\s+Peek\b/m, "class Peek");
    const h2Calls: string[][] = [];
    const h2 = async (args: string[]) => {
      h2Calls.push(args);
      if (args[0] === "message" && args[1] === "send") {
        return { code: 0, stdout: JSON.stringify({ message: { message_id: `msg_${h2Calls.length}` }, status: "queued" }), stderr: "" };
      }
      if (args[0] === "message" && (args[1] === "cancel" || args[1] === "interrupt")) {
        return { code: 0, stdout: JSON.stringify({ status: "cancelled", outcome: "cancelled", command_id: "cmd_1" }), stderr: "" };
      }
      if (args[0] === "artifact") {
        return { code: 0, stdout: JSON.stringify({ artifact_id: "art_1", kind: "diff", content: "+ok" }), stderr: "" };
      }
      return { code: 0, stdout: "{}", stderr: "" };
    };
    const sharedCalls: any[] = [];
    const env: Record<string, any> = {
      View: class {},
      div: () => ({}),
      image: () => ({}),
      svg: () => ({}),
      h_flex: () => ({}),
      v_flex: () => ({}),
      Popup: { new: () => ({}) },
      TextareaState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
      Textarea: () => ({}),
      InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
      Input: () => ({}),
      TextView: { markdown: () => ({}) },
      ScrollHandle: { new: () => ({}) },
      agents: () => [],
      terminals: () => [],
      panes: () => [],
      spaces: () => [],
      focused: () => null,
      run: () => null,
      theme: () => ({}),
      settings: () => ({ language: "en", dark: true }),
      home: () => "/home/test",
      props: () => ({}),
      closeOverlay: () => {},
      openOverlay: () => {},
      checking: () => false,
      h2,
      exec: async () => ({ code: 0, stdout: "", stderr: "" }),
      notify: () => {},
      shared: () => null,
      setShared: (k: string, v: any) => sharedCalls.push([k, v]),
      nextCommand: undefined,
      keys: () => [],
      appWindow: () => ({}),
      readImageDataUrl: async () => null,
      pasteClipboardAttachments: () => [],
      prepareAttachments: () => [],
      pickAttachments: async () => [],
      readEventStream,
      sendCoreMessage,
      cancelCoreMessage,
      interruptCoreMessage,
      readCoreArtifact,
      renderEventDegradedBanner: () => ({}),
      renderEventStreamPanel: () => ({}),
      renderPtyBlockedBanner: () => ({}),
      renderTerminalSnapshot: () => ({}),
      withShortcut: (s: string) => s,
      shortcutFor: () => "",
      fastTextDigest: () => "",
      fenceFor: () => "```",
      isMathLang: () => false,
      isMermaidLang: () => false,
      prepareMarkdownWithMath: (s: string) => s,
      preserveIndentForWrap: (s: string) => s,
      withAlpha: (c: string) => c,
      stopMouse: () => {},
      stopScroll: () => {},
    };
    const Peek = new Function(...Object.keys(env), `${stripped}\nreturn Peek;`)(...Object.values(env));
    const inst: any = new Peek();
    inst.cx = { notify() {} };
    inst.activeTerminal = () => "t1";
    inst.scheduleReload = () => {};

    const sent = await inst.sendViaCoreQueue("t1", "hello world", { kind: "message.send" });
    expect(sent).toMatchObject({ ok: true, status: "queued" });
    expect(h2Calls[0].slice(0, 7)).toEqual([
      "message",
      "send",
      "--session",
      "t1",
      "--sender",
      "ui",
      "--recipient",
    ]);
    expect(h2Calls[0]).toContain("--allow-queue");
    expect(h2Calls[0]).toContain("--json");
    expect(h2Calls[0].slice(-2)).toEqual(["--", "hello world"]);

    await inst.eventCardAction({ eventId: "e1", messageId: "msg_1" }, "cancel", inst.cx);
    await inst.eventCardAction({ eventId: "e1", messageId: "msg_1" }, "interrupt", inst.cx);
    await inst.eventCardAction({ eventId: "e1", bodyText: "retry me" }, "retry", inst.cx);
    await inst.eventCardAction({ eventId: "e1", artifactId: "art_1" }, "view_artifact", inst.cx);
    expect(h2Calls[1]).toEqual(["message", "cancel", "--session", "t1", "--id", "msg_1", "--json"]);
    expect(h2Calls[2]).toEqual(["message", "interrupt", "--session", "t1", "--id", "msg_1", "--json"]);
    expect(h2Calls[3].slice(0, 2)).toEqual(["message", "send"]);
    expect(h2Calls[3].slice(-2)).toEqual(["--", "retry me"]);
    expect(h2Calls[4]).toEqual(["artifact", "read", "art_1", "--json"]);
    expect(inst.eventArtifact).toMatchObject({ artifactId: "art_1", kind: "diff", content: "+ok" });

    inst.eventState = {
      terminal: "t1",
      projection: projectEvents([evt({ seq: 4, kind: "turn.started", payload: { status: "started" } })]),
    };
    inst.markEventsRead("t1", inst.cx);
    expect(inst.eventState.projection.cards[0].unread).toBe(false);
    expect(sharedCalls[0][0]).toBe("peek.event_read");
    expect(sharedCalls[0][1]).toEqual({ t1: 4 });

    expect(inst.activeEventMessageCard("t1")?.messageId).toBe("msg_1");
    inst.isPtyMode = () => true;
    await inst.interruptAgent("t1", inst.cx);
    expect(h2Calls.at(-1)).toEqual(["message", "interrupt", "--session", "t1", "--id", "msg_1", "--json"]);

    inst.eventState = null;
    await inst.interruptAgent("t1", inst.cx);
    expect(h2Calls.at(-1)).toEqual(["interrupt", "--json", "t1"]);
  });
});
