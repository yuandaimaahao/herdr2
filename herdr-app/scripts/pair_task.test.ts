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

test("manual CLI keeps existing deliveries inspectable without sending new work", async () => {
  const { d, binding, tree, ui, rec } = await fixture();
  ui.install(d, { bound: true, binding, manualCliMain: true });
  d.rebaseConflict = { id: rec.id, files: ["a.txt"] };
  expect(findById(tree(), "pair-diff-candidate")).toBeTruthy();
  expect(findById(tree(), "pair-task-rollback")).toBeTruthy();
  expect(findById(tree(), "pair-rebase-delegate")).toBeNull();
  expect(findById(tree(), "pair-reject")).toBeNull();
});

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

  test(lang + " offers a copy-only binding check while a managed CLI is waiting for hooks", async () => {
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
    expect(card).toContain(zh ? "可复制绑定检查" : "copy the binding check");
    expect(card).toContain("/hooks");
    let copied = "";
    let notified = 0;
    findById(tree(), "pair-copy-binding-check").click({}, {
      notify() { notified++; },
      write_to_clipboard: (s: string) => { copied = s; },
    });
    expect(copied).toContain("h2 pair status --compact");
    expect(copied).toContain(zh ? "核实当前会话的 Pair 绑定" : "verify the Pair binding");
    expect(copied).toContain(zh ? "报告是否已绑定 Pair 及已有任务" : "report any existing task");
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
    expect(textOf(tree())).not.toContain("/hooks");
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
      ? ["已收回执", "Pair 自验 · 通过", "独立验证 · 未通过", "CLI 状态栏"]
      : ["Receipt received", "Worker check · Passed", "Core check · Failed", "CLI status bar"])]) expect(both).toContain(label);
    delete rec.verify;
    expect(textOf(tree())).toContain(zh ? "无独立验证记录" : "No independent check");
    binding.subModel.source = "acp_config";
    expect(textOf(tree())).toContain(zh ? "智能体配置" : "Agent config");
    binding.subAddr = "a9";
    expect(textOf(tree())).not.toContain("observed-model");
    delete rec.workerCheck;
    rec.receiptState = "not_submitted";
    task.phase = rec.status = "error";
    expect(textOf(tree())).toContain(zh ? "任务未发送" : "Prompt not sent");
    expect(textOf(tree())).not.toContain(zh ? "Pair 未报告验证结果" : "No worker report");
    rec.receiptState = "stale";
    expect(textOf(tree())).toContain(zh ? "回执不属本次派单" : "Stale receipt");
    delete rec.receiptState;
    task.phase = rec.status = "dispatching";
    expect(textOf(tree())).not.toContain(zh ? "Pair 未报告验证结果" : "No worker report");
  });

  test(lang + " surfaces local-edit drift warning and copies a worker handoff reminder", async () => {
    const { d, binding, tree, calls } = await fixture(lang);
    binding.awareness = {
      launchSource: "managed",
      cliKind: "agy",
      noticeId: "n1",
      acknowledgedMs: 1_700_000_000_000,
      localEditDriftFiles: 3,
    };
    const rendered = textOf(tree());
    expect(rendered).toContain(zh ? "绕过 Pair 直接修改了 3 个本仓文件" : "Main edited 3 repo file(s) directly while worker stayed idle");
    let copied = "";
    findById(tree(), "pair-copy-worker-reminder").click({}, { ...cx, write_to_clipboard: (s: string) => { copied = s; } });
    expect(copied).toContain("h2 pair dispatch --from-dirty");
    expect(calls).toEqual([]);
    delete binding.awareness.localEditDriftFiles;
    expect(findById(tree(), "pair-copy-worker-reminder")).toBeNull();
  });

  test(lang + " distinguishes starting, awaiting-user, ready, failure and not-started worker states", async () => {
    const { ui, tree, d } = await fixture(lang);
    const label = (binding: any) => ui.worker(binding).label;
    expect(label({ status: "starting", subAddr: null, subLive: false })).toBe(zh ? "Pair 启动中" : "Worker starting");
    expect(label({ status: "awaiting_user", subLive: true, subAddr: "a2" })).toBe(zh ? "Pair 等待处理" : "Awaiting your action");
    expect(label({ status: "error", subLive: true, subAddr: "a2" })).toBe(zh ? "Pair 启动失败" : "Worker failed");
    expect(label({ status: "ready", subLive: true, subAddr: "a2", subState: "idle" })).toBe(zh ? "Pair 空闲" : "Worker idle");
    expect(label({ status: "ready", subLive: false, subAddr: null })).toBe(zh ? "Pair 未启动" : "Worker not started");

    d.doBind = async () => {};
    d.openWorker = () => {};
    d.binding = {
      status: "awaiting_user",
      subLive: true,
      subAddr: "a2",
      startupMessage: "Resolve the trust prompt in worker terminal",
      history: [],
    };
    const rendered = textOf(tree());
    expect(rendered).toContain("Resolve the trust prompt in worker terminal");
    expect(findById(tree(), "pair-open-worker")).toBeTruthy();
    expect(findById(tree(), "pair-retry-worker")).toBeNull();

    d.binding = { status: "error", subLive: true, subAddr: "a2", lastError: "ACP auth failed", history: [] };
    expect(textOf(tree())).toContain("ACP auth failed");
    expect(findById(tree(), "pair-retry-worker")).toBeTruthy();
    expect(findById(tree(), "pair-open-worker")).toBeTruthy();
  });

  test(lang + " separates idle, waiting, pending and integration outcomes", async () => {
    const { ui, binding, tree, rec, task, click, d } = await fixture(lang);
    expect(ui.worker(binding).label).toBe(zh ? "Pair 空闲" : "Worker idle");
    for (const s of zh ? ["待合入", "第 2 轮", "验证通过", "审查已跳过"] : ["Awaiting merge", "Round 2", "Verified", "Review skipped"]) {
      expect(textOf(tree())).toContain(s);
    }
    task.phase = "blocked";
    task.nextActions = ["live"];
    binding.pendingPermission = { title: "Read config?" };
    binding.pendingQuestion = { questions: [{ question: "Which directory?" }] };
    expect(ui.worker(binding).label).toBe(zh ? "Pair 等待回复" : "Worker waiting");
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
    expect(textOf(tree())).toContain(zh ? "Pair 自验 · 跳过" : "Worker check · Skipped");
    expect(textOf(tree())).toContain("missing SDK");
  });

  test(lang + " renders rebase outcomes and delegate-conflicts actions", async () => {
    const { ui, rec, task, tree, click, calls, d } = await fixture(lang);
    task.nextActions = ["rebase", "merge"];
    expect(findById(tree(), "pair-rebase")).toBeTruthy();
    expect(textOf(findById(tree(), "pair-rebase"))).toContain(zh ? "变基到最新" : "Rebase to latest");
    expect(findById(tree(), "pair-rebase-delegate")).toBeNull();

    expect(ui.resultText("rebase", { dispatchId: "dp2", status: "up_to_date", newBase: "main" }, rec))
      .toContain(zh ? "无需变基" : "nothing to rebase");
    const rebased = ui.resultText("rebase", {
      dispatchId: "dp2", status: "rebased", newBase: "fedcba9876543210",
      newCandidate: "abcdef1234567890", resolvedByWorker: true,
    }, rec);
    expect(rebased).toContain("abcdef123456");
    expect(rebased).toContain(zh ? "冲突已由 Pair 解决" : "conflicts resolved by worker");
    const conflicted = ui.resultText("rebase", {
      dispatchId: "dp2", status: "conflict", conflictFiles: ["left.rs", "right.rs"],
    }, rec);
    expect(conflicted).toContain("left.rs");
    expect(conflicted).toContain("right.rs");

    d.reply = () => ({ dispatchId: "dp2", status: "rebased", newBase: "fedcba98765432", newCandidate: "1234abcd5678ef90", resolvedByWorker: true });
    await click("rebase");
    expect(calls[0]).toEqual(["rebase", "--main", "a1", "--dispatch-id", "dp2"]);
    expect(d.notice).toContain("1234abcd5678");
    expect(d.notice).toContain(zh ? "冲突已由 Pair 解决" : "resolved by worker");
    expect(d.error).toBeNull();
    expect(findById(tree(), "pair-rebase-delegate")).toBeNull();

    d.reply = () => ({
      dispatchId: "dp2", status: "conflict", conflictFiles: ["src/conflict.rs"],
      recoveryRef: "refs/herdr2/recovery/dp2",
      preflight: { targetHead: "deadbeef", aheadCommits: [{ sha: "abc123456789", subject: "feat: target moved" }], overlappingFiles: ["src/a.rs"], cleanMergeable: false, conflictFiles: ["src/conflict.rs"] },
    });
    await click("rebase");
    expect(d.notice).toContain("src/conflict.rs");
    expect(d.rebaseConflict).toEqual({
      id: "dp2", files: ["src/conflict.rs"], recoveryRef: "refs/herdr2/recovery/dp2",
      preflight: d.rebaseConflict.preflight,
    });
    const conflictTree = tree();
    for (const s of ["src/conflict.rs", "refs/herdr2/recovery/dp2", "feat: target moved", "src/a.rs"]) {
      expect(textOf(conflictTree)).toContain(s);
    }
    expect(findById(conflictTree, "pair-rebase-delegate")).toBeTruthy();
    expect(textOf(findById(conflictTree, "pair-rebase-delegate"))).toContain(zh ? "交给 Pair 解冲突" : "Delegate conflicts");

    d.reply = () => ({ dispatchId: "dp2", status: "rebased", newBase: "fedcba98765432", newCandidate: "9999abcd0000ffff", resolvedByWorker: true });
    await click("rebase-delegate");
    expect(calls.filter((a) => a[0] === "rebase").at(-1)).toEqual(["rebase", "--main", "a1", "--dispatch-id", "dp2", "--delegate"]);
    expect(d.notice).toContain("9999abcd0000");
    expect(d.rebaseConflict).toBeNull();
  });

  test(lang + " shows stale-base preflight diagnostics on manual_required merge", async () => {
    const { rec, task, tree, click, calls, d } = await fixture(lang);
    task.nextActions = ["merge", "merged", "reject", "rebase"];
    d.reply = () => ({
      dispatchId: "dp2", merged: false, status: "manual_required", reason: "target branch moved",
      files: ["src/overlap.rs"],
      preflight: {
        targetHead: "1234abcd5678ef90",
        aheadCommits: [
          { sha: "aaaa1111bbbb", subject: "feat: changed target" },
          { sha: "cccc2222dddd", subject: "fix: another change" },
        ],
        overlappingFiles: ["src/overlap.rs"],
        cleanMergeable: false,
        conflictFiles: ["src/conflict.rs"],
      },
    });
    await click("merge");
    expect(calls[0]).toEqual(["merge", "--main", "a1", "--dispatch-id", "dp2", "--candidate", "abc123"]);
    expect(d.mergePreflight?.id).toBe(rec.id);
    const card = textOf(tree());
    for (const s of [
      "feat: changed target", "fix: another change", "src/overlap.rs", "src/conflict.rs",
      zh ? "过期基线预检" : "Stale base preflight",
      zh ? "目标分支领先 2 个提交" : "2 ahead commit(s)",
      zh ? "重叠文件" : "Overlapping files",
      zh ? "冲突文件" : "Conflict files",
    ]) expect(card).toContain(s);
    expect(findById(tree(), "pair-rebase")).toBeTruthy();
    expect(findById(tree(), "pair-rebase-delegate")).toBeTruthy();
    expect(textOf(findById(tree(), "pair-rebase"))).toContain(zh ? "变基到最新" : "Rebase to latest");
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

test("binding confirmation is independent of hook delivery, fallback and a live dispatch", async () => {
  const { d, binding, tree, calls } = await fixture("zh-CN");
  d.mainLocal = "t7b";
  const awareness: any = { launchSource: "managed_resume", noticeId: "n1" };
  d.binding = { awareness, bindingEpoch: 1, fullSpecInjectedEpoch: 0, bindNotice: "armed", status: "ready" };
  expect(textOf(tree())).toContain("托管恢复");
  expect(textOf(tree())).toContain("等待主 Agent 确认");
  awareness.acknowledgedMs = 1700000000000;
  expect(textOf(tree())).toContain("主 Agent 已确认绑定");
  expect(textOf(tree())).toContain("等待投递协作规则");
  expect(textOf(tree())).not.toContain("已返回协作规则");
  awareness.lastHook = "PostToolUse";
  awareness.lastHookMs = 1700000000001;
  d.binding = { ...binding, awareness, bindingEpoch: 1, fullSpecInjectedEpoch: 1, activeDispatchId: "dp2" };
  expect(textOf(tree())).toContain("PostToolUse");
  expect(textOf(tree())).toContain("已返回协作规则");
  expect(textOf(tree())).toContain("dp2");
  d.binding = { awareness: { launchSource: "fresh_fallback" }, status: "ready", bindingEpoch: 1, fullSpecInjectedEpoch: 0 };
  expect(textOf(tree())).toContain("原对话恢复失败");
  expect(findById(tree(), "pair-copy-dispatch")).toBeNull();
  d.mainLocal = "t7b";
  d.binding.awareness.launchSource = "shell";
  expect(textOf(tree())).toContain("请通过「+」");
  expect(findById(tree(), "pair-copy-dispatch")).toBeNull();
  d.binding.awareness.launchSource = "managed";
  d.binding.fullSpecInjectedEpoch = 2;
  expect(textOf(tree())).toContain("投递状态未知");
  expect(findById(tree(), "pair-copy-dispatch")).toBeNull();
  d.binding.fullSpecInjectedEpoch = 0;
  d.mainLocal = "a2";
  d.binding.awareness = { launchSource: "acp", noticeId: "n2" };
  d.binding.bindNotice = "queued";
  expect(textOf(tree())).toContain("Pair 提醒已排队");
  expect(textOf(tree())).not.toContain("/hooks");
  expect(calls).toEqual([]);
});

test("a different candidate never inherits the earlier check", async () => {
  const { rec, tree } = await fixture("zh-CN");
  rec.verify = { ok: true, verifiedCommit: "previous" };
  rec.candidate = { commit: "next" };
  expect(textOf(tree())).not.toContain("验证通过");
  expect(textOf(tree())).toContain("重新验收");
  rec.verify = null;
  rec.receiptState = "superseded";
  expect(textOf(tree())).toContain("旧候选证据已归档");
});

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";
  test(lang + " distinguishes cliKind, hookIssue, idle state and visibility with history or confirmation", async () => {
    const { d, binding, tree, calls } = await fixture(lang);
    d.mainLocal = "t4";

    // 1. Codex waiting (neutral waiting prompt, not a fault) -> shows /hooks trust hint with PostToolUse
    d.binding = {
      status: "ready", bindingEpoch: 1, fullSpecInjectedEpoch: 0, bindNotice: "armed", history: [],
      awareness: { launchSource: "managed", cliKind: "codex", noticeId: "n1" },
    };
    let txt = textOf(tree());
    expect(txt).toContain("Codex");
    expect(txt).toContain("/hooks");
    expect(txt).toContain("PostToolUse");
    expect(txt).toContain(zh ? "等待工具回调或下一条消息" : "Waiting for a tool call or the next message");
    expect(txt).not.toContain(zh ? "尚无回调机会" : "no callback opportunity yet");
    expect(findById(tree(), "pair-copy-binding-check")).toBeTruthy();

    // 2. Claude / CodeBuddy / Agy -> no /hooks trust hint
    for (const [kind, hookName] of [["claude", "PreToolUse"], ["codebuddy", "PreToolUse"], ["agy", "PreInvocation"]] as const) {
      d.binding.awareness = { launchSource: "managed", cliKind: kind, noticeId: "n1" };
      txt = textOf(tree());
      expect(txt).toContain(hookName);
      expect(txt).not.toContain("/hooks");
    }

    // 3. core_unreachable coexisting with armed + historical task + prior confirmation -> no idle/armed prompt
    d.binding = {
      ...binding,
      bindingEpoch: 2,
      fullSpecInjectedEpoch: 1,
      bindNotice: "armed",
      awareness: {
        launchSource: "managed_resume",
        cliKind: "claude",
        hookIssue: "core_unreachable",
        lastHookFailureMs: 1700000000123,
        acknowledgedMs: 1700000000000,
        noticeId: "n2",
      },
    };
    txt = textOf(tree());
    expect(txt).toContain(zh ? "主 Agent 已确认绑定" : "Main confirmed binding");
    expect(txt).toContain("H2_SESSION");
    expect(txt).toContain("2023-11-14 22:13:20 UTC");
    expect(txt).not.toContain(zh ? "等待工具回调或下一条消息" : "Waiting for a tool call or the next message");
    expect(txt).not.toContain(zh ? "尚无回调机会" : "no callback opportunity yet");
    let copied = "";
    findById(tree(), "pair-copy-binding-check").click({}, { ...cx, write_to_clipboard: (s: string) => { copied = s; } });
    expect(copied).toContain("h2 pair status --compact");
    expect(copied).not.toContain("h2 pair dispatch");
    expect(calls).toEqual([]);

    // 4. custom_settings with armed for codex vs claude -> conditional check guidance, no overclaiming or armed line
    d.binding.awareness = { launchSource: "managed", cliKind: "codex", hookIssue: "custom_settings", noticeId: "n3" };
    txt = textOf(tree());
    expect(txt).toContain("hooks.UserPromptSubmit");
    expect(txt).toContain("/hooks");
    expect(txt).toContain(zh ? "尚未观察到本轮投递" : "has not been observed yet");
    expect(txt).not.toContain(zh ? "规则未投递" : "did not deliver");
    expect(txt).not.toContain(zh ? "移除" : "remove");
    expect(txt).not.toContain(zh ? "等待工具回调或下一条消息" : "Waiting for a tool call or the next message");

    d.binding.awareness = { launchSource: "managed", cliKind: "claude", hookIssue: "custom_settings", noticeId: "n3" };
    txt = textOf(tree());
    expect(txt).toContain("--settings");
    expect(txt).toContain(zh ? "尚未观察到本轮投递" : "has not been observed yet");
    expect(txt).not.toContain(zh ? "合并" : "Merge");
    expect(txt).not.toContain("/hooks");

    // 5. Delivered + confirmed + activeDispatchId -> shows deliveredMs timestamp
    d.binding.fullSpecInjectedEpoch = 2;
    d.binding.activeDispatchId = "dp2";
    d.binding.awareness = {
      launchSource: "managed",
      cliKind: "codex",
      deliveredMs: 1700000000456,
      acknowledgedMs: 1700000000789,
      noticeId: "n4",
    };
    txt = textOf(tree());
    expect(txt).toContain(zh ? "已返回协作规则" : "Pair instructions returned");
    expect(txt).toContain(zh ? "主 Agent 已确认绑定" : "Main confirmed binding");
    expect(txt).toContain("dp2");
    expect(findById(tree(), "pair-copy-binding-check")).toBeNull();
    expect(calls).toEqual([]);
  });
}

test("mixed provider shows repository locations and bases without delegating provider conflicts", async () => {
  const { tree, rec, binding, d } = await fixture("zh-CN");
  binding.cwd = "/parent";
  rec.candidate.providerRepos = {
    "@sdk": { location: "local", base: "111", commit: "222" },
    "frameworks/base": { location: "buildlink", base: "333", commit: "444" },
    "@core": { location: "remote", backend: "forge", profile: "west", base: "555", commit: "555" },
  };
  d.rebaseConflict = { id: rec.id, files: ["@sdk/test"] };
  const body = textOf(tree());
  expect(body).toContain("本机 · @sdk · 111 → 222");
  expect(body).toContain("远端 · Buildlink · frameworks/base · 333 → 444");
  expect(body).toContain("远端 · forge · west · @core · 555 · 无改动");
  expect(body).toContain("/parent ← /work");
  expect(findById(tree(), "pair-rebase-delegate")).toBeNull();
});

for (const lang of ["en", "zh-CN"]) {
  const zh = lang === "zh-CN";
  test(lang + " surfaces busyOp phase, elapsed time and cancel-reset action", async () => {
    const { d, binding, tree, ui } = await fixture(lang);
    const simpleCalls: any[] = [];
    d.doSimpleAction = (_cx: any, name: string, args: string[], notice: string) => {
      simpleCalls.push({ name, args, notice });
    };

    // 1. Empty history with explore busyOp
    d.binding = {
      status: "ready",
      subLive: true,
      subState: "idle",
      history: [],
      busyOp: "explore",
      busyPhase: "snapshot_before",
      busyElapsedMs: 5200,
    };
    expect(ui.worker(d.binding).label).toBe(zh ? "Pair 探查中" : "Pair exploring");
    let root = tree();
    let card = findById(root, "pair-busy-op");
    expect(card).toBeTruthy();
    expect(textOf(card)).toContain(zh ? "探查中 · 采集工作区快照 · 5s" : "Exploring · snapshotting worktree · 5s");
    const resetBtn = findById(root, "pair-busy-reset");
    expect(resetBtn).toBeTruthy();
    resetBtn.click({}, cx);
    expect(simpleCalls).toHaveLength(1);
    expect(simpleCalls[0].name).toBe("reset");
    expect(simpleCalls[0].args).toEqual(["reset", "--main", "a1"]);

    // 2. Active task view also renders busyOp banner
    d.binding = {
      ...binding,
      busyOp: "dispatch",
      busyPhase: "running_worker",
      busyElapsedMs: 12400,
    };
    root = tree();
    card = findById(root, "pair-busy-op");
    expect(card).toBeTruthy();
    expect(textOf(card)).toContain(zh ? "派发中 · Pair 执行中 · 12s" : "Dispatching · Pair running · 12s");
    expect(findById(root, "pair-busy-reset")).toBeTruthy();

    // 3. Clearing busyOp removes the banner
    delete d.binding.busyOp;
    delete d.binding.busyPhase;
    delete d.binding.busyElapsedMs;
    expect(findById(tree(), "pair-busy-op")).toBeNull();
  });
}
