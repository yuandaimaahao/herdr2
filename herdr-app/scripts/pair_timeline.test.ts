import { test, expect } from "bun:test";
import { element, findById, textOf, loadStrippedMod } from "./test_harness.ts";

const cx = { notify() {} };
const theme = {
  popover: "#101010", foreground: "#ffffff", muted: "#888888", dim: "#777777",
  border: "#444444", raised: "#1a1a1a", hover: "#222222", accent: "#3b82f6",
};

async function fixture(language = "en") {
  const settings = () => ({ language });
  const rev = await loadStrippedMod(
    "../defaults/mods/pair/reviewer_ui.js",
    ["settings"],
    [settings],
    ["statusMeta", "reviewBadgeInfo", "formatCompactTokens"],
  ) as any;
  const globals = {
    settings,
    statusMeta: rev.statusMeta,
    reviewBadgeInfo: rev.reviewBadgeInfo,
    formatCompactTokens: rev.formatCompactTokens,
    div: element,
    v_flex: element,
    h_flex: element,
    Input: { new: element },
  };
  const ui = await loadStrippedMod(
    "../defaults/mods/pair/timeline_ui.js",
    Object.keys(globals),
    Object.values(globals),
    ["canReplyToMessage", "replyBlockReason", "buildReplyArgs", "resetReplyDraftForRefresh", "submitReply", "renderTimelineSection"],
  ) as any;

  const calls: string[][] = [];
  let draft = "";
  const input = { value: () => draft, set_value: (v: string) => { draft = v; } };
  const oldRec = {
    id: "dp1",
    taskId: "dp1",
    taskTitle: "Initial design",
    status: "merged",
    elapsedMs: 4200,
    usage: { inputTokens: 1200, outputTokens: 300 },
    review: {
      verdict: "changes_requested",
      summary: "Handle empty input",
      findings: [{ severity: "major", file: "src/lib.rs", line: 12, message: "Check empty slice" }],
    },
    summary: "Merged initial pass",
    messages: [
      { sequence: 1, taskRev: 0, atMs: 1_700_000_000_000, kind: "progress", messageId: "m0", text: "Old dispatch note" },
    ],
  };
  const curRec = {
    id: "dp2",
    taskId: "dp1",
    taskTitle: "Refine protocol",
    status: "blocked",
    elapsedMs: 65_000,
    usage: { inputTokens: 2000, cachedReadTokens: 500, outputTokens: 800 },
    messages: [
      { sequence: 1, taskRev: 2, atMs: 1_700_000_010_000, kind: "progress", messageId: "m1", text: "Parsed schema" },
      {
        sequence: 2,
        taskRev: 2,
        atMs: 1_700_000_020_000,
        kind: "proposal",
        messageId: "m2",
        text: "Choose framing",
        options: ["NDJSON", "Content-Length"],
        recommended: "NDJSON",
      },
      {
        sequence: 3,
        taskRev: 2,
        atMs: 1_700_000_030_000,
        kind: "decision",
        messageId: "m3",
        replyTo: "m2",
        text: "Use NDJSON",
        selected: "NDJSON",
      },
      {
        sequence: 4,
        taskRev: 2,
        atMs: 1_700_000_040_000,
        kind: "ack",
        messageId: "m4",
        replyTo: "m3",
        text: "Acknowledged",
      },
    ],
  };
  const binding: any = {
    history: [oldRec, curRec],
    mailbox: {
      dispatchId: "dp2",
      taskRev: 2,
      cursor: 4,
      pending: ["m2"],
      canReply: true,
      unresolved: 1,
      decisionWaitMs: 12_500,
      reworkCount: 2,
      duplicateDispatches: 1,
    },
  };
  const d: any = {
    mainLocal: "a1",
    machine: null,
    bound: true,
    manualCliMain: false,
    taskStale: false,
    busy: null,
    loading: false,
    binding,
    replyInput: input,
    replyTargetId: null,
    replySelectedByMsg: {},
    replySubmittedIds: {},
    timelineExpandedMsgs: {},
    pill: (id: string, label: string, _active: boolean, fn: Function) => element().id(id).child(label).on_click(fn),
    callPair: async (args: string[]) => {
      calls.push(args);
      return { ok: true };
    },
    refreshTask: async () => {
      ui.resetReplyDraftForRefresh(d);
    },
  };
  const tree = () => ui.renderTimelineSection(d, theme)?.node;
  return { d, ui, calls, oldRec, curRec, binding, tree, setDraft: (v: string) => { draft = v; } };
}

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";

  test(lang + " renders mailbox metrics, message kinds, options and collapsible older dispatches", async () => {
    const { d, tree } = await fixture(lang);
    const root = tree();
    const txt = textOf(root);
    for (const s of zh
      ? ["任务时间线", "未决 1", "等待 12.5 s", "返工 2", "重复派单 1", "进展", "方案", "答复", "确认", "待答复", "（推荐）", "已选：NDJSON", "历史派单 (1)"]
      : ["Task timeline", "Unresolved 1", "Wait 12.5 s", "Rework 2", "Duplicates 1", "Progress", "Proposal", "Decision", "Ack", "Pending", "(recommended)", "Selected: NDJSON", "Older dispatches (1)"]) {
      expect(txt).toContain(s);
    }
    expect(txt).toContain("1m 5s");
    expect(txt).toContain("2.5k");
    expect(txt).toContain("800");
    // Older dispatch is collapsed by default.
    expect(txt).not.toContain("Old dispatch note");
    findById(root, "pair-timeline-toggle-older").click({}, cx);
    const expanded = textOf(tree());
    expect(expanded).toContain("Old dispatch note");
    expect(expanded).toContain("Check empty slice");
    expect(expanded).toContain("Merged initial pass");
    expect(d.timelineShowOlder).toBe(true);
  });

  test(lang + " submits proposal reply with exact option and CLI args", async () => {
    const { d, tree, calls, setDraft } = await fixture(lang);
    // Proposal requires selecting an option first.
    await findById(tree(), "pair-reply-submit-m2").click({}, cx);
    expect(calls).toEqual([]);
    expect(d.error).toContain(zh ? "必须选择一个选项" : "Select an option");

    // Pick recommended option and submit with empty text -> falls back to selected option text.
    findById(tree(), "pair-tl-opt-m2-0").click({}, cx);
    setDraft("");
    await findById(tree(), "pair-reply-submit-m2").click({}, cx);
    expect(calls).toEqual([
      ["reply", "--main", "a1", "--id", "dp2", "--task-rev", "2", "--reply-to", "m2", "--selected", "NDJSON", "--", "NDJSON"],
    ]);
    expect(d.error).toBeNull();
    expect(d.notice).toContain(zh ? "主动恢复" : "Resume the worker");
    expect(d.replySubmittedIds.m2).toBe(true);

    // Duplicate submission before refresh clears `pending` is blocked.
    expect(findById(tree(), "pair-reply-submit-m2")).toBeNull();
  });
}

test("collapses long message list and long message body without hiding pending items", async () => {
  const { d, curRec, binding, tree } = await fixture("en");
  const longText = "L".repeat(300);
  curRec.messages = [
    { sequence: 1, taskRev: 2, atMs: 1_700_000_001_000, kind: "question", messageId: "q1", text: longText },
    { sequence: 2, taskRev: 2, atMs: 1_700_000_002_000, kind: "progress", messageId: "p2", text: "hidden-2" },
    { sequence: 3, taskRev: 2, atMs: 1_700_000_003_000, kind: "progress", messageId: "p3", text: "msg-3" },
    { sequence: 4, taskRev: 2, atMs: 1_700_000_004_000, kind: "progress", messageId: "p4", text: "msg-4" },
    { sequence: 5, taskRev: 2, atMs: 1_700_000_005_000, kind: "progress", messageId: "p5", text: "msg-5" },
    { sequence: 6, taskRev: 2, atMs: 1_700_000_006_000, kind: "progress", messageId: "p6", text: "msg-6" },
  ];
  binding.mailbox.pending = ["q1"];
  const collapsed = textOf(tree());
  // Pending question stays visible even when older than the latest 4 messages.
  expect(collapsed).toContain("Show more");
  expect(collapsed).not.toContain("hidden-2");
  expect(collapsed).toContain("msg-6");
  findById(tree(), "pair-timeline-toggle-all").click({}, cx);
  expect(textOf(tree())).toContain("hidden-2");
  findById(tree(), "pair-tl-expand-q1").click({}, cx);
  expect(textOf(tree())).toContain(longText);
});

test("guards block remote, stale, manual CLI, legacy Core, mismatched rev/id, and non-replyable kinds", async () => {
  const { d, ui, curRec, oldRec, binding, calls } = await fixture("en");
  const proposal = curRec.messages[1];
  const progress = curRec.messages[0];

  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(true);
  expect(ui.canReplyToMessage(d, curRec, progress)).toBe(false);
  expect(ui.canReplyToMessage(d, oldRec, oldRec.messages[0])).toBe(false);

  // Remote session is read-only.
  d.machine = "builder";
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  expect(ui.replyBlockReason(d, curRec, proposal)).toContain("Local");
  d.machine = null;

  // Stale task is read-only.
  d.taskStale = true;
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  d.taskStale = false;

  // Manual CLI is read-only.
  d.manualCliMain = true;
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  d.manualCliMain = false;

  // Legacy Core without mailbox is read-only.
  const mb = binding.mailbox;
  delete binding.mailbox;
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  binding.mailbox = { ...mb, canReply: false };
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);

  // Mismatched taskRev / dispatchId rejected.
  binding.mailbox = { ...mb, taskRev: 1 };
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  binding.mailbox = { ...mb, dispatchId: "dp_other" };
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);

  // Invalid binding / shell launchSource rejected.
  binding.mailbox = mb;
  d.bound = false;
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  d.bound = true;
  binding.awareness = { launchSource: "shell" };
  expect(ui.canReplyToMessage(d, curRec, proposal)).toBe(false);
  delete binding.awareness;

  expect(() => ui.buildReplyArgs(d, curRec, proposal, "UnknownOption", "hi")).toThrow();
  await ui.submitReply(d, cx, curRec, proposal);
  expect(calls).toEqual([]);
});

test("question/blocked reply trims text and rejects empty input", async () => {
  const { d, ui, curRec, binding, calls, setDraft } = await fixture("en");
  const blocked = { sequence: 5, taskRev: 2, atMs: 1_700_000_050_000, kind: "blocked", messageId: "b1", text: "Need token" };
  curRec.messages.push(blocked);
  binding.mailbox.pending = ["b1"];
  d.replyTargetId = "b1";
  setDraft("   ");
  await ui.submitReply(d, cx, curRec, blocked);
  expect(calls).toEqual([]);
  expect(d.error).toContain("Enter a reply");

  setDraft("  Use test fixture  ");
  await ui.submitReply(d, cx, curRec, blocked);
  expect(calls).toEqual([
    ["reply", "--main", "a1", "--id", "dp2", "--task-rev", "2", "--reply-to", "b1", "--", "Use test fixture"],
  ]);
});

test("reply text and selection stay scoped to one dispatch, revision and question", async () => {
  const { d, tree, binding, curRec, setDraft } = await fixture();
  const msg = { ...curRec.messages[0], kind: "question", messageId: "q2" };
  curRec.messages.push(msg);
  binding.mailbox.pending.push("q2");
  findById(tree(), "pair-tl-opt-m2-0").click({}, cx);
  setDraft("only for this proposal");
  findById(tree(), "pair-tl-open-reply-q2").click({}, cx);
  expect(d.replyInput.value()).toBe("");
  setDraft("for the old dispatch");
  binding.mailbox.dispatchId = curRec.id = "dp3";
  tree();
  expect(d.replyInput.value()).toBe("");
  expect(d.replySelectedByMsg.m2).toBeUndefined();
  binding.mailbox.pending = ["q2"];
  findById(tree(), "pair-reply-cancel-q2").click({}, cx);
  expect(findById(tree(), "pair-reply-submit-q2")).toBeNull();
  binding.mailbox.canResume = true;
  binding.mailbox.pending = [];
  expect(textOf(tree())).toContain("h2 pair resume --id dp3 --task-rev 2");
});

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";
  test(lang + " displays structured progress stage and provider verification evidence", async () => {
    const { curRec, tree } = await fixture(lang);
    curRec.messages.push({
      sequence: 5,
      taskRev: 2,
      atMs: 1_700_000_050_000,
      kind: "progress",
      messageId: "m5",
      stage: "deploying",
      text: "Installing services build",
    });
    curRec.verification = {
      target: "services",
      required: ["build", "deploy", "device-check", "feature-check"],
    };
    curRec.verificationResult = {
      ok: false,
      kind: "provider_verified",
      target: "services",
      candidate: "cand_1",
      reason: "required checks not PASS: feature-check=missing",
      evidence: {
        target: "services",
        candidate: "cand_1",
        buildId: "b_77",
        checks: { build: "PASS", deploy: "PASS", "device-check": "FAIL" },
        fresh: false,
        sourceRestored: true,
      },
    };
    const txt = textOf(tree());
    for (const s of zh
      ? ["阶段：部署中", "[部署中]", "Provider 验证未通过", "目标 services", "批次 b_77", "已过期", "源码已恢复", "build: PASS", "device-check: FAIL", "feature-check: 缺失"]
      : ["Stage: Deploying", "[Deploying]", "Provider verification failed", "target services", "batch b_77", "stale", "source restored", "build: PASS", "device-check: FAIL", "feature-check: missing"]) {
      expect(txt).toContain(s);
    }
    curRec.verificationResult = {
      ok: true,
      kind: "provider_verified",
      target: "services",
      candidate: "cand_1",
      evidence: {
        target: "services",
        candidate: "cand_1",
        buildId: "b_78",
        checks: { build: "PASS", deploy: "PASS", "device-check": "PASS", "feature-check": "PASS" },
        fresh: true,
        sourceRestored: true,
      },
    };
    const passed = textOf(tree());
    expect(passed).toContain(zh ? "Provider 验证通过" : "Provider verified");
    expect(passed).toContain(zh ? "最新" : "fresh");
    expect(passed).toContain("b_78");
  });
}
