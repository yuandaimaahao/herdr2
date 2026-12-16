import { test, expect } from "bun:test";
import { element, findById, textOf, loadStrippedMod } from "./test_harness.ts";

const cx = { notify() {} };
async function fixture(language = "en") {
  const settings = () => ({ language });
  const { statusMeta } = await loadStrippedMod("../defaults/mods/pair/reviewer_ui.js", ["settings"], [settings], ["statusMeta"]);
  const globals = { settings, statusMeta, div: element, v_flex: element, h_flex: element, Input: { new: element } };
  const { taskUi: ui } = await loadStrippedMod("../defaults/mods/pair/task_ui.js", Object.keys(globals), Object.values(globals), ["taskUi"]);
  const calls: string[][] = [];
  const input = () => {
    let text = "";
    return { value: () => text, set_value: (v: string) => { text = v; } };
  };
  const rec: any = {
    id: "dp2", taskId: "dp1", taskTitle: "Fix tests", status: "pending", worktree: "/work",
    verify: { ok: true, reason: "passed" }, reviewSkippedReason: "no reviewer",
    candidate: { commit: "abc123", targetBranch: "main" },
  };
  const task: any = {
    taskId: "dp1", dispatchId: "dp2", round: 2, phase: "pending", execCwd: "/work/pkg",
    nextActions: ["diff", "attempt", "live", "merge", "merged", "reject", "rollback"],
  };
  const binding: any = { history: [rec], activeTask: task, subLive: true, subState: "idle", subAddr: "a2" };
  const d: any = {
    mainLocal: "a1", machine: "builder", binding,
    commitInput: input(), steerInput: input(), dismissRollbackPreview() {},
    pill: (id: string, label: string, _active: boolean, fn: Function) => element().id(id).child(label).on_click(fn),
    callPair: async (args: string[]) => {
      calls.push(args);
      if (args[0] === "status") return { bound: true, binding: d.binding };
      return d.reply(args);
    },
  };
  const tree = () => ui.render(d, {})?.node;
  const click = (id: string) => findById(tree(), "pair-" + id).click({}, cx);
  return { d, rec, task, binding, tree, click, calls, ui };
}

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";
  test(lang + " shows CLI hook progress and copies a first dispatch request without sending it", async () => {
    const { d, tree, calls } = await fixture(lang);
    d.binding = { status: "ready", bindingEpoch: 2, fullSpecInjectedEpoch: 1, history: [] };
    expect(tree()).toBeUndefined();
    d.mainLocal = "t4";
    expect(textOf(tree())).toContain("/hooks");
    expect(textOf(tree())).toContain("UserPromptSubmit");
    expect(textOf(tree())).toContain("PostCompact");
    let copied = "";
    findById(tree(), "pair-copy-dispatch").click({}, { ...cx, write_to_clipboard: (s: string) => { copied = s; } });
    expect(copied).toContain("h2 pair status --compact");
    expect(copied).toContain("h2 pair dispatch --stdin --compact");
    expect(calls).toEqual([]);
    d.binding.fullSpecInjectedEpoch = 2;
    expect(textOf(tree())).not.toContain("/hooks");
    expect(textOf(tree())).toContain(zh ? "等待首次派单" : "Awaiting first dispatch");
    d.binding.activeDispatchId = "dp1";
    expect(tree()).toBeUndefined();
  });

  test(lang + " offers a copy-only binding check for manually started Codex sessions without hooks", async () => {
    const { d, tree, calls, ui } = await fixture(lang);
    const first = { status: "ready", bindingEpoch: 2, fullSpecInjectedEpoch: 1, history: [] };
    for (const bad of ["a1", "t0", "t1a", "tmp", ""]) {
      d.mainLocal = bad;
      d.binding = { ...first };
      expect(ui.awaitingFirstDispatch(bad, d.binding)).toBe(false);
      expect(tree()).toBeUndefined();
    }
    for (const addr of ["t1", "t9z", "t65jk", "t6p"]) {
      d.mainLocal = addr;
      d.binding = { ...first };
      expect(ui.awaitingFirstDispatch(addr, d.binding)).toBe(true);
      expect(tree()).toBeDefined();
    }
    d.mainLocal = "t6p";
    const card = textOf(tree());
    expect(card).toContain(zh ? "手动启动的 Codex" : "Manually started Codex");
    expect(card).toContain(zh ? "可能没有加载 Herdr2 钩子" : "may lack Herdr2 hooks");
    let copied = "";
    let notified = 0;
    findById(tree(), "pair-copy-binding-check").click({}, {
      notify() { notified++; },
      write_to_clipboard: (s: string) => { copied = s; },
    });
    expect(copied).toContain("h2 pair status --compact");
    expect(copied).toContain(zh ? "核实当前会话的 Pair 绑定" : "verify the Pair binding");
    expect(copied).toContain(zh ? "报告是否已绑定副手及已有任务" : "report any existing task");
    expect(copied).not.toContain("h2 pair dispatch");
    expect(copied).not.toContain(zh ? "开始实施" : "Implement the agreed plan");
    expect(d.notice).toContain(zh ? "请粘贴到主会话" : "Paste into the main session");
    expect(calls).toEqual([]);
    expect(notified).toBe(1);
    let request = "";
    findById(tree(), "pair-copy-dispatch").click({}, { ...cx, write_to_clipboard: (s: string) => { request = s; } });
    expect(request).toContain("h2 pair dispatch --stdin --compact");
    expect(calls).toEqual([]);
    d.binding.fullSpecInjectedEpoch = 2;
    expect(textOf(tree())).not.toContain(zh ? "手动启动的 Codex" : "Manually started Codex");
    expect(findById(tree(), "pair-copy-binding-check")).toBeNull();
    expect(findById(tree(), "pair-copy-dispatch")).not.toBeNull();
  });

  test(lang + " keeps receipt, worker checks, independent verification and model provenance separate", async () => {
    const { binding, rec, task, tree } = await fixture(lang);
    Object.assign(binding, { spec: { model: "requested-model" }, subModel: { model: "observed-model", source: "cli_status_bar" } });
    Object.assign(rec, { subAddr: "a2", elapsedMs: 1893, receiptState: "received",
      workerCheck: { status: "passed" }, verify: { ok: false, reason: "assertion failed" } });
    const both = textOf(tree());
    for (const label of ["1.9 s", "requested-model", "observed-model", "assertion failed", ...(zh
      ? ["已收回执", "副手自验 · 通过", "独立验证 · 未通过", "CLI 状态栏"]
      : ["Receipt received", "Worker check · Passed", "Core check · Failed", "CLI status bar"])]) expect(both).toContain(label);
    delete rec.verify;
    expect(textOf(tree())).toContain(zh ? "无独立验证记录" : "No independent check");
    binding.subModel.source = "acp_config";
    expect(textOf(tree())).toContain(zh ? "ACP 配置" : "ACP config");
    binding.subAddr = "a9";
    expect(textOf(tree())).not.toContain("observed-model");
    delete rec.workerCheck;
    rec.receiptState = "not_submitted";
    task.phase = rec.status = "error";
    expect(textOf(tree())).toContain(zh ? "任务未发送" : "Prompt not sent");
    expect(textOf(tree())).not.toContain(zh ? "副手未报告验证结果" : "No worker report");
    rec.receiptState = "stale";
    expect(textOf(tree())).toContain(zh ? "回执不属本次派单" : "Stale receipt");
    delete rec.receiptState;
    task.phase = rec.status = "dispatching";
    expect(textOf(tree())).not.toContain(zh ? "副手未报告验证结果" : "No worker report");
  });

  test(lang + " separates idle, waiting, pending and integration outcomes", async () => {
    const { ui, binding, tree, rec, task, click, d } = await fixture(lang);
    expect(ui.worker(binding).label).toBe(zh ? "副手空闲" : "Worker idle");
    for (const s of zh ? ["待合入", "第 2 轮", "验证通过", "审查已跳过"] : ["Awaiting merge", "Round 2", "Verified", "Review skipped"]) {
      expect(textOf(tree())).toContain(s);
    }
    task.phase = "blocked";
    task.nextActions = ["live"];
    binding.pendingPermission = { title: "Read config?" };
    binding.pendingQuestion = { questions: [{ question: "Which directory?" }] };
    expect(ui.worker(binding).label).toBe(zh ? "副手等待回复" : "Worker waiting");
    for (const s of ["builder/a2", "Read config?", "Which directory?"]) expect(textOf(tree())).toContain(s);
    for (const id of ["merge", "steer", "finish"]) expect(findById(tree(), "pair-" + id)).toBeNull();
    delete binding.pendingPermission;
    delete binding.pendingQuestion;
    task.phase = "pending";
    task.nextActions = ["merge"];
    for (const applied of [true, false]) {
      const status = applied ? "applied" : "merged";
      const landedCommit = applied ? undefined : "deadc0de";
      d.reply = () => ({ dispatchId: rec.id, merged: true, status, landedCommit });
      await click("merge");
      expect(d.notice).toContain(applied ? (zh ? "尚未提交" : "uncommitted") : landedCommit);
      expect(d.notice).not.toContain("undefined");
    }
    task.nextActions = ["rollback"];
    rec.status = "merged";
    task.phase = "applied";
    rec.landed = { worktreeApplied: true };
    expect(textOf(tree())).toContain(zh ? "尚未提交" : "Uncommitted");
    expect(textOf(tree())).not.toContain("undefined");
    task.phase = "merged";
    rec.landed = { landedCommit: "deadc0de" };
    expect(textOf(tree())).toContain("deadc0de");
  });

  test(lang + " keeps takeover findings and pins finish to both IDs", async () => {
    const { binding, rec, task, tree, click, calls, d } = await fixture(lang);
    rec.status = task.phase = "rejected";
    rec.summary = "obsolete merge instructions";
    task.nextActions = ["takeover"];
    expect(textOf(findById(tree(), "pair-takeover"))).toBe(zh ? "接管隔离工作区" : "Take over checkout");
    d.reply = () => ({ dispatchId: "dp2", taskId: "dp1", execCwd: "/work/pkg" });
    await click("takeover");
    expect(calls[0]).toEqual(["takeover", "--main", "a1", "--dispatch-id", "dp2"]);
    binding.takeover = { taskId: "dp1", verifyCmd: "cargo test", recoveryRef: "refs/recover", findings: [{ file: "a.rs", message: "fix panic" }] };
    task.phase = "taken_over";
    task.nextActions = ["finish", "live"];
    const hint = zh ? "展开主会话" : "Expand the main session";
    expect(textOf(tree())).toContain(hint);
    binding.subLive = false;
    expect(textOf(tree())).not.toContain(hint);
    binding.reviewerLive = true;
    expect(textOf(tree())).toContain(hint);
    for (const s of ["builder", "/work/pkg", "fix panic", "refs/recover"]) expect(textOf(tree())).toContain(s);
    expect(textOf(tree())).not.toContain("obsolete merge");
    d.reply = () => ({ dispatchId: "dp3", merged: true, status: "merged", landedCommit: "new" });
    await click("finish");
    expect(calls[2]).toEqual(["finish", "--main", "a1", "--dispatch-id", "dp2", "--task-id", "dp1"]);
    expect(d.notice).toContain("new");
    d.reply = () => ({ dispatchId: "dp4", merged: false, status: "manual_required", reason: "overlap" });
    await click("finish");
    expect(d.notice).toBeNull();
    expect(d.error).toContain("overlap");
    d.reply = () => ({ dispatchId: "dp5", merged: false, status: "done" });
    await click("finish");
    expect(d.notice).toContain(zh ? "无改动" : "no changes");
    rec.workerCheck = { status: "skipped", summary: "missing SDK" };
    expect(textOf(tree())).toContain(zh ? "副手自验 · 跳过" : "Worker check · Skipped");
    expect(textOf(tree())).toContain("missing SDK");
  });
}

test("late live reply cannot replace a round diff or a new dispatch", async () => {
  const { d, ui, click, calls, tree, rec, binding } = await fixture();
  rec.revertedUnhintedFiles = ["outside.rs"];
  rec.evidenceIssues = ["missing attachment"];
  rec.externalPatches = [{ repo: "api", source: "remote", files: ["api.ts"], sha256: "digest" }];
  let finish: any;
  d.reply = () => new Promise(resolve => { finish = resolve; });
  const late = click("diff-live");
  d.reply = () => ({ dispatchId: "dp2", attempt: true, patch: "+round" });
  await click("diff-attempt");
  finish({ dispatchId: "dp2", live: true, patch: "+late" });
  await late;
  expect(calls[0]).toContain("--live");
  expect(calls[1]).toContain("--attempt");
  expect(textOf(tree())).toContain("+round");
  expect(textOf(tree())).not.toContain("+late");
  d.reply = () => ({ dispatchId: "dp2", postRef: "external:api", patch: "+service" });
  await click("diff-external-0");
  expect(calls[2].slice(-2)).toEqual(["--external-repo", "api"]);
  for (const s of ["outside.rs", "missing attachment", "api.ts", "digest", "+service"]) expect(textOf(tree())).toContain(s);
  d.reply = () => ({ dispatchId: "dp2", patch: "+wrong" });
  await click("diff-attempt");
  expect(textOf(tree())).not.toContain("+wrong");
  ui.install(d, { bound: true, binding: { ...binding, history: [{ ...rec, id: "dp3" }] } });
  expect(d.taskDiff).toBeNull();
  expect(findById(tree(), "pair-merge")).toBeNull();
});

test("double click and conflicts trigger one write and one read, stale clicks only read", async () => {
  const { d, calls, tree, rec, binding } = await fixture();
  const btn = findById(tree(), "pair-merge");
  d.reply = () => ({ dispatchId: "dp2", status: "manual_required", merged: false, reason: "conflict", files: ["foo.rs"] });
  await Promise.all([btn.click({}, cx), btn.click({}, cx)]);
  expect(calls.map(a => a[0])).toEqual(["merge", "status"]);
  expect(d.error).toContain("foo.rs");
  expect(d.notice).toBeNull();
  binding.history = [{ ...rec, candidate: { commit: "replacement" } }];
  await btn.click({}, cx);
  expect(calls.map(a => a[0])).toEqual(["merge", "status", "status"]);
  expect(d.error).toContain("changed");
});

test("older targets hide unsupported writes and failed reads disable actions until refreshed", async () => {
  const { d, tree, task, binding, ui, click, calls } = await fixture();
  task.phase = "dispatching";
  task.nextActions = ["steer"];
  d.steerInput.set_value("check tests");
  d.reply = () => ({ delivered: true });
  await click("steer");
  expect(calls[0]).toEqual(["steer", "--main", "a1", "--dispatch-id", "dp2", "--no-interrupt", "check tests"]);
  const read = d.callPair;
  d.callPair = () => { throw new Error("offline"); };
  await ui.refresh(d, cx);
  expect(findById(tree(), "pair-steer")).toBeNull();
  d.callPair = read;
  await ui.refresh(d, cx);
  expect(findById(tree(), "pair-steer")).toBeTruthy();
  delete binding.activeTask;
  expect(textOf(tree())).toContain("Legacy Core");
  for (const id of ["merge", "steer", "takeover", "finish"]) expect(findById(tree(), "pair-" + id)).toBeNull();
});

test("unbinding a pending checkout previews affected files without discarding", async () => {
  const { ui, d, rec } = await fixture();
  const seen: string[] = [];
  d.doRollbackDispatch = (_cx: unknown, id: string) => seen.push(id);
  await ui.unbind(d, cx, rec);
  expect(seen).toEqual(["dp2"]);
  expect(d.error).toContain("--keep-sub");
});
