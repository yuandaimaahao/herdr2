// The target Core owns the task state. An idle worker can still have a pending delivery.
import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { settings } from "herdr";
import { statusMeta } from "./reviewer_ui.js";

const tr = (en, zh) => String(settings()?.language || "").startsWith("zh") ? zh : en;
const latest = (b) => b?.history?.[b.history.length - 1];
const message = (e) => [e?.message || String(e), e?.hint].filter(Boolean).join(" · ");
const stale = () => tr("Task changed. Refresh and inspect it again.", "任务已变化，请刷新后重新查看。");
const current = (b) => {
  const r = latest(b), task = b?.activeTask;
  return r?.id && task?.dispatchId === r.id && task.taskId === (r.taskId || r.id) ? task : null;
};

function worker(b) {
  if (b?.takeover) return { label: tr("Main in control", "主会话已接管"), color: "#06b6d4" };
  const status = String(b?.status || "").toLowerCase();
  if (status === "starting") return { label: tr("Worker starting", "Pair 启动中"), color: "#3b82f6" };
  if (status === "awaiting_user") return { label: tr("Awaiting your action", "Pair 等待处理"), color: "#f59e0b" };
  if (status === "error") return { label: tr("Worker failed", "Pair 启动失败"), color: "#ef4444" };
  if (b?.busyOp === "explore") return { label: tr("Pair exploring", "Pair 探查中"), color: "#3b82f6" };
  if (b && !b.subAddr && !b.subLive && status === "ready") return { label: tr("Worker not started", "Pair 未启动"), color: "#94a3b8" };
  if (!b?.subLive) return { label: tr("Worker offline", "Pair 未运行"), color: "#94a3b8" };
  if (b.pendingPermission || b.pendingQuestion) return { label: tr("Worker waiting", "Pair 等待回复"), color: "#f59e0b" };
  if (b.subState === "working") return { label: tr("Worker busy", "Pair 执行中"), color: "#3b82f6" };
  if (b.subState === "idle" || status === "ready") return { label: tr("Worker idle", "Pair 空闲"), color: "#22c55e" };
  return { label: tr("Worker online", "Pair 在线"), color: "#06b6d4" };
}

function startupInfo(b) {
  const status = String(b?.status || "").toLowerCase();
  const startupMessage = String(b?.startupMessage || "").trim();
  if (status === "starting") {
    return [startupMessage || tr("Worker is starting…", "Pair 正在启动…"), "#3b82f6"];
  }
  if (status === "awaiting_user") {
    return [
      startupMessage || tr("Worker needs your action in its terminal.", "Pair 正在等待你在终端中处理启动提示。"),
      "#f59e0b",
    ];
  }
  if (status === "error") {
    return [String(b?.lastError || "").trim() || tr("Paired sub-agent failed to start.", "Pair 启动失败。"), "#ef4444"];
  }
  return null;
}

function workerStartupCard(d, t) {
  const info = startupInfo(d.binding);
  if (!info) return null;
  const b = d.binding;
  const status = String(b?.status || "").toLowerCase();
  const canRetry = status === "error" && typeof d.doBind === "function";
  const canOpen = Boolean(b?.subLive) && typeof d.openWorker === "function";
  const card = v_flex()
    .id("pair-worker-startup")
    .gap(6)
    .p(10)
    .rounded(8)
    .bg(t.raised ?? "#1a1a1a")
    .border_1()
    .border_color(`${info[1]}66`)
    .child(div().text_size(12).text_color(info[1]).child(info[0]));
  if (canRetry || canOpen) {
    const row = h_flex().gap(6);
    if (canRetry) {
      row.child(d.pill("pair-retry-worker", tr("Retry worker start", "重试启动 Pair"), true, (_e, cx) => d.doBind(cx, "bind")));
    }
    if (canOpen) {
      row.child(d.pill("pair-open-worker", tr("Open worker terminal", "打开 Pair 终端"), false, (_e, cx) => d.openWorker(cx)));
    }
    card.child(row);
  }
  return card;
}

function install(d, data) {
  const old = latest(d.binding), next = latest(data.binding);
  if (old?.id !== next?.id) {
    d.mergePreflight = d.rebaseConflict = null;
  }
  if (old?.id !== next?.id || old?.status !== next?.status || old?.candidate?.commit !== next?.candidate?.commit ||
      d.binding?.takeover?.taskId !== data.binding?.takeover?.taskId) {
    d.commitInput?.set_value?.("");
    d.steerInput?.set_value?.("");
    d.taskDiff = d.expandedDispatchId = d.rollbackPreview = d.rollbackForceConfirmId = d.rollbackConflictId = null;
    d.diffCache = {};
  }
  d.bound = Boolean(data.bound);
  d.manualCliMain = data.manualCliMain === true;
  d.binding = data.binding ?? null;
  d.taskStale = false;
}

async function refresh(d, cx) {
  const serial = d.taskRead = (d.taskRead || 0) + 1;
  try {
    const data = await d.callPair(["status", "--main", d.mainLocal]);
    if (serial !== d.taskRead) return;
    if (typeof data.bound !== "boolean" || (data.bound && !data.binding)) throw new Error(stale());
    install(d, data);
    if (d.errorFromRefresh) d.error = null;
    d.errorFromRefresh = false;
  } catch (e) {
    if (serial !== d.taskRead) return;
    d.taskStale = true;
    d.errorFromRefresh = true;
    d.error = message(e);
  } finally {
    cx.notify();
  }
}

async function inspect(d, cx, rec, mode, repo) {
  if (d.busy || d.taskStale || latest(d.binding)?.id !== rec.id) return;
  const args = ["diff", "--main", d.mainLocal, "--dispatch-id", rec.id];
  if (mode === "live") args.push("--live");
  if (mode === "attempt") args.push("--attempt");
  if (mode === "external") args.push("--external-repo", repo);
  const view = { id: rec.id, mode, repo, loading: true };
  d.taskDiff = view;
  cx.notify();
  try {
    const data = await d.callPair(args);
    if (data.dispatchId !== rec.id || (mode === "live" && !data.live) ||
        (mode === "attempt" && !data.attempt) || (mode === "external" && data.postRef !== "external:" + repo) ||
        (mode === "candidate" && rec.candidate && data.postRef !== rec.candidate.commit)) throw new Error(stale());
    const patch = String(data.patch || "");
    view.patch = patch.slice(0, 8000);
    view.short = data.truncated || patch.length > view.patch.length;
  } catch (e) {
    view.error = message(e);
  } finally {
    view.loading = false;
    if (d.taskDiff === view) cx.notify();
  }
}

function resultText(action, r, rec) {
  if (action === "rebase" || action === "rebase_delegate") {
    if (!r?.dispatchId || r.dispatchId !== rec.id) throw new Error(stale());
    if (r.status === "up_to_date") return tr("Already at the latest target tip; nothing to rebase.", "已在目标分支最新提交上，无需变基。");
    if (r.status === "rebased") {
      const sha = String(r.newCandidate || "").slice(0, 12);
      let msg = tr("Rebased onto the latest target", "已变基到目标分支最新提交");
      if (sha) msg += tr(" · candidate ", " · 候选提交 ") + sha;
      if (r.resolvedByWorker) msg += tr(" · conflicts resolved by worker", " · 冲突已由 Pair 解决");
      return msg;
    }
    if (r.status === "conflict") {
      const files = (r.conflictFiles || r.files || []).join(", ");
      let msg = tr("Rebase conflicts", "变基冲突");
      if (files) msg += tr(" · ", " · ") + files;
      if (r.resolvedByWorker) msg += tr(" · unresolved", " · 尚未解决");
      return msg;
    }
    throw new Error([r.reason, r.files?.join(", "), r.hint].filter(Boolean).join(" · ") || tr("No confirmed rebase result. Check status.", "未确认变基结果，请核对状态。"));
  }
  if (action === "steer") {
    if (!r.delivered) throw new Error(tr("Guidance was not delivered.", "补充指令未送达。"));
    return tr("Guidance queued.", "补充指令已入队。");
  }
  if (action === "finish") {
    if (!r.dispatchId || r.dispatchId === rec.id) throw new Error(stale());
    if (r.status === "done" && r.merged === false) return tr("Finished with no changes.", "接管已结束，无改动。");
    action = "merge";
  } else if (r.dispatchId !== rec.id) throw new Error(stale());
  if (action === "takeover" && r.taskId === (rec.taskId || rec.id) && r.execCwd) return tr("Main took over the checkout.", "主会话已接管隔离工作区。");
  if (action === "reject" && r.status === "rejected") return tr("Checkout kept for edits.", "已保留工作区，可继续修改。");
  if (action === "merge" && r.merged && r.status === "applied") return tr("Applied to working tree. Still uncommitted.", "已应用到工作区，尚未提交。");
  if ((action === "merged" || (action === "merge" && r.merged && r.status === "merged")) && r.landedCommit)
    return tr("Integrated ", "已合入 ") + r.landedCommit + (r.manual ? tr(" · Manual reversal required", " · 仅能手动撤销") : "");
  throw new Error([r.reason, r.files?.join(", "), r.hint].filter(Boolean).join(" · ") || tr("No confirmed result. Check status.", "未确认操作结果，请核对状态。"));
}

async function act(d, cx, rec, action) {
  if (d.busy || d.loading) return;
  const task = current(d.binding), last = latest(d.binding);
  const isRebase = action === "rebase" || action === "rebase_delegate";
  const cliAction = action === "rebase_delegate" ? "rebase" : action;
  const decision = ["merge", "merged", "reject"].includes(action);
  const args = [cliAction, "--main", d.mainLocal, "--dispatch-id", rec.id];
  d.notice = d.error = null;
  d.errorFromRefresh = false;
  d.busy = action;
  d.taskRead = (d.taskRead || 0) + 1;
  d.dismissRollbackPreview(cx);
  let failure = "";
  try {
    const rebaseAllowed = Boolean(task?.nextActions?.includes("rebase") || d.mergePreflight?.id === rec.id || d.rebaseConflict?.id === rec.id);
    if (d.taskStale || !rec.id || rec.id !== last?.id || rec.status !== last.status ||
        rec.candidate?.commit !== last.candidate?.commit || rec.taskId !== last.taskId ||
        !(isRebase ? rebaseAllowed : task?.nextActions?.includes(action))) throw new Error(stale());
    const manual = action === "merged" && last.status === "manual_required" && last.byMain;
    if ((decision && ((!manual && last.status !== "pending") || !last.candidate?.commit)) ||
        (isRebase && !last.candidate?.commit)) throw new Error(stale());
    if (action === "merge") args.push("--candidate", rec.candidate.commit);
    if (action === "rebase_delegate") args.push("--delegate");
    if (action === "merged") {
      const sha = String(d.commitInput.value() || "").trim();
      if (!sha) throw new Error(tr("Enter the landed commit SHA.", "请填写实际合入的提交 SHA。"));
      args.push("--commit", sha);
    }
    if (action === "finish") args.push("--task-id", task.taskId);
    if (action === "steer") {
      const text = String(d.steerInput.value() || "").trim();
      if (!text) throw new Error(tr("Enter guidance.", "请填写补充指令。"));
      args.push("--no-interrupt", text);
    }
    const res = await d.callPair(args, isRebase ? 60000 : 30000);
    if (action === "merge" && res.status === "manual_required" && res.preflight) {
      d.mergePreflight = { id: rec.id, preflight: res.preflight, reason: res.reason };
    } else if (action === "merge" && d.mergePreflight?.id === rec.id) {
      d.mergePreflight = null;
    }
    if (isRebase) {
      if (res.status === "conflict") {
        d.rebaseConflict = { id: rec.id, files: res.conflictFiles || res.files || [], recoveryRef: res.recoveryRef, preflight: res.preflight };
      } else if (res.status === "rebased" || res.status === "up_to_date") {
        if (d.rebaseConflict?.id === rec.id) d.rebaseConflict = null;
        if (d.mergePreflight?.id === rec.id) d.mergePreflight = null;
      }
    }
    d.notice = resultText(action, res, rec);
    if (res.externalRepos?.length) d.notice += tr(" · Check separately ", " · 请另行核对 ") + res.externalRepos.join(", ");
    if (action === "steer") d.steerInput.set_value("");
  } catch (e) {
    failure = message(e);
  } finally {
    await refresh(d, cx);
    if (failure) d.error = [failure, d.taskStale && d.error].filter(Boolean).join(" · ");
    d.busy = null;
    cx.notify();
  }
}

function unavailable(b) {
  return ["shell", "fresh_fallback"].includes(b?.awareness?.launchSource);
}

function validEpochs(b) {
  return Number.isSafeInteger(b.bindingEpoch) && b.bindingEpoch > 0 &&
    Number.isSafeInteger(b.fullSpecInjectedEpoch) && b.fullSpecInjectedEpoch >= 0 &&
    b.fullSpecInjectedEpoch <= b.bindingEpoch;
}

function awaitingFirstDispatch(main, b) {
  // Terminal addresses are `t` + a digit 1-9 + consonants/digits (e.g. t1, t1b, t6p).
  return /^t[1-9][0-9bcdfghjkmnpqrstvwxyz]*$/.test(main) && b?.status === "ready" && !b.activeDispatchId &&
    !b.takeover && !b.history?.length && !b.totalDispatches && !unavailable(b) && validEpochs(b);
}

const BINDING_CHECK_PROMPT = () => tr(
  "Run h2 pair status --compact to verify the Pair binding for this session and report any existing task. Do not edit files or dispatch work; this check does not authorize implementation.",
  "请运行 h2 pair status --compact 核实当前会话的 Pair 绑定，并报告是否已绑定 Pair 及已有任务。请勿修改文件或派单；这项检查不构成实施授权。",
);

const WORKER_REMINDER_PROMPT = () => tr(
  "You edited files in this bound repository directly while the paired worker stayed idle. Please trust the configured worker and delegate remaining implementation and tests via h2 pair dispatch --from-dirty --stdin --compact (or commit a checkpoint first) instead of editing locally.",
  "你刚才绕过 Pair 直接修改了本仓文件。请相信已配置的 Pair Agent，将剩余本仓实现与测试通过 h2 pair dispatch --from-dirty --stdin --compact（或先提交 checkpoint 后）派给 Pair 处理，不要继续在本地直接改本仓代码。",
);

function copyWorkerReminderPill(d) {
  return d.pill("pair-copy-worker-reminder", tr("Copy worker reminder", "复制 Pair 提醒"), false, (_e, cx) => {
    cx.write_to_clipboard(WORKER_REMINDER_PROMPT());
    d.notice = tr("Copied. Paste into the main session to hand work back to the worker.", "已复制。请粘贴到主会话，提醒其将工作交回 Pair。");
    cx.notify();
  });
}

function copyBindingCheckPill(d) {
  return d.pill("pair-copy-binding-check", tr("Copy binding check", "复制绑定检查"), false, (_e, cx) => {
    cx.write_to_clipboard(BINDING_CHECK_PROMPT());
    d.notice = tr("Copied. Paste into the main session to verify the binding.", "已复制。请粘贴到主会话核实绑定。");
    cx.notify();
  });
}

function cliDeliveryHint(a) {
  if (a?.launchSource === "acp") return null;
  const kind = a?.cliKind;
  if (kind === "codex") {
    return tr(
      "Codex: if Pair is still waiting after a new message, check trust in /hooks (UserPromptSubmit, PostToolUse, and PostCompact) or copy the binding check.",
      "Codex：若发送新消息后仍在等待，请在 /hooks 中核对信任与 UserPromptSubmit / PostToolUse / PostCompact，或复制绑定检查。",
    );
  }
  if (kind === "claude" || kind === "codebuddy") {
    const label = kind === "codebuddy" ? "CodeBuddy" : "Claude";
    return tr(
      `${label}: delivered on UserPromptSubmit or matching PreToolUse. If still waiting after a new message, copy the binding check.`,
      `${label}：将在 UserPromptSubmit 或匹配的 PreToolUse 时投递；若发消息后仍在等待，可复制绑定检查。`,
    );
  }
  if (kind === "agy") {
    return tr(
      "Agy: delivered on PreInvocation. If still waiting after a new message, copy the binding check.",
      "Agy：将在 PreInvocation 时投递；若发消息后仍在等待，可复制绑定检查。",
    );
  }
  if (!kind) {
    return tr(
      "If Pair is still waiting after a new message, copy the binding check or review UserPromptSubmit and PostCompact in /hooks.",
      "若发送新消息后仍在等待，可复制绑定检查，或在 /hooks 中核对 UserPromptSubmit 与 PostCompact。",
    );
  }
  return tr(
    "If Pair is still waiting after a new message, copy the binding check to verify this session.",
    "若发送新消息后仍在等待，可复制绑定检查核实当前会话。",
  );
}

function hookIssueText(a, stamp) {
  if (a?.hookIssue === "core_unreachable") {
    const at = Number.isFinite(a.lastHookFailureMs) ? " (" + stamp(a.lastHookFailureMs) + ")" : "";
    return tr(
      `Hook could not reach Core${at}. Check that the Herdr2 Core daemon is running and H2_SESSION/socket matches, then send a new message or run the read-only binding check.`,
      `回调未能连接 Core${at}。请确认 Herdr2 Core 守护进程正在运行且 H2_SESSION / 套接字一致，再发送新消息或运行只读绑定检查。`,
    );
  }
  if (a?.hookIssue === "custom_settings") {
    if (a.cliKind === "codex") {
      return tr(
        "Custom Codex hook config detected and Pair delivery has not been observed yet. If a prompt was already sent, verify whether Herdr2's hooks.UserPromptSubmit hook is retained and trusted in /hooks, or run the read-only binding check.",
        "检测到自定义 Codex Hook 配置，且尚未观察到本轮投递。若已发送过消息，请核对是否保留了 Herdr2 的 hooks.UserPromptSubmit 钩子并在 /hooks 中受信任，或运行只读绑定检查。",
      );
    }
    if (a.cliKind === "claude" || a.cliKind === "codebuddy") {
      const label = a.cliKind === "codebuddy" ? "CodeBuddy" : "Claude";
      return tr(
        `Custom ${label} --settings detected and Pair delivery has not been observed yet. If a prompt was already sent, check whether your settings include Herdr2's UserPromptSubmit and PreToolUse hooks, or run the read-only binding check.`,
        `检测到自定义 ${label} --settings 配置，且尚未观察到本轮投递。若已发送过消息，请核对当前配置是否包含 Herdr2 的 UserPromptSubmit 与 PreToolUse 钩子，或运行只读绑定检查。`,
      );
    }
    return tr(
      "Custom CLI settings detected and Pair delivery has not been observed yet. If a prompt was already sent, verify whether Herdr2's hook configuration is active, or run the read-only binding check.",
      "检测到自定义配置，且尚未观察到本轮投递。若已发送过消息，请核对 Herdr2 钩子配置是否生效，或运行只读绑定检查。",
    );
  }
  return null;
}

// Keep delivery, confirmation and dispatch independent. A status check can
// lead to a confirmation even when the CLI has never run a hook.
function awarenessCard(b, t, d = null, showStandaloneCheck = false) {
  const a = b?.awareness;
  if (!a) return null;
  const card = v_flex().id("pair-awareness").gap(4).min_w(0);
  const line = (text, color = t.muted) => card.child(div().text_size(11.5).text_color(color).child(text));
  const source = {
    managed: tr("Managed launch", "托管启动"), managed_resume: tr("Managed resume", "托管恢复"),
    fresh_fallback: tr("New conversation", "已新建对话"), shell: tr("Shell", "普通终端"), acp: "CLI",
  }[a.launchSource] || tr("Unknown launch", "启动来源未知");
  const cli = {
    codex: "Codex", claude: "Claude", codebuddy: "CodeBuddy", agy: "Agy", zcode: "ZCode",
  }[a.cliKind];
  const stamp = ms => new Date(ms).toISOString().replace("T", " ").slice(0, 19) + " UTC";
  line([source, cli, Number.isSafeInteger(b.bindingEpoch) && tr("Binding ", "绑定轮次 ") + b.bindingEpoch, b.activeDispatchId].filter(Boolean).join(" · "));
  if (a.launchSource === "shell") {
    line(tr("Launch an agent with + before adding a worker.", "请通过「+」启动智能体，再添加 Pair。"), "#f59e0b");
    return card;
  }
  if (a.launchSource === "fresh_fallback") {
    line(tr("Resume failed. Check the prior task before unbinding and adding the worker again.",
      "原对话恢复失败。请先核对旧任务，再解绑并重新添加 Pair。"), "#f59e0b");
    return card;
  }
  const issue = hookIssueText(a, stamp);
  if (issue) line(issue, "#f59e0b");
  if (a.lastHook && Number.isFinite(a.lastHookMs)) line(a.lastHook + " · " + stamp(a.lastHookMs));
  const waiting = validEpochs(b) && b.fullSpecInjectedEpoch < b.bindingEpoch;
  if (b.bindNotice === "armed" && !issue) line(tr("Waiting for a tool call or the next message", "等待工具回调或下一条消息"));
  if (b.bindNotice === "queued") line(tr("Pair reminder queued (attaches on next prompt)", "Pair 提醒已排队（将在下次提示时附带）"));
  if (validEpochs(b)) {
    if (b.fullSpecInjectedEpoch === b.bindingEpoch) {
      const at = Number.isFinite(a.deliveredMs) ? " · " + stamp(a.deliveredMs) : "";
      line(tr("Pair instructions returned", "已返回协作规则") + at);
    } else if (waiting) line(tr("Waiting for Pair instructions", "等待投递协作规则"));
  } else line(tr("Delivery unknown", "投递状态未知"));
  if (Number.isFinite(a.acknowledgedMs)) {
    line(tr("Main confirmed binding", "主 Agent 已确认绑定") + " · " + stamp(a.acknowledgedMs), t.foreground);
  } else if (a.noticeId) line(tr("Awaiting main confirmation", "等待主 Agent 确认"), t.foreground);
  else line(tr("Confirmation unknown", "确认状态未知"));
  if (Number.isFinite(a.localEditDriftFiles) && a.localEditDriftFiles > 0) {
    line(
      tr(
        `Main edited ${a.localEditDriftFiles} repo file(s) directly while worker stayed idle`,
        `检测到主会话绕过 Pair 直接修改了 ${a.localEditDriftFiles} 个本仓文件`,
      ),
      "#f59e0b",
    );
    if (d) card.child(h_flex().gap(6).child(copyWorkerReminderPill(d)));
  }
  const needsCheck = Boolean(a.hookIssue || waiting || (a.noticeId && !Number.isFinite(a.acknowledgedMs)));
  if (showStandaloneCheck && waiting && !a.hookIssue) {
    const hint = cliDeliveryHint(a);
    if (hint) line(hint);
  }
  if (showStandaloneCheck && d && needsCheck) {
    card.child(h_flex().gap(6).child(copyBindingCheckPill(d)));
  }
  return card;
}

function firstDispatchCard(d, t) {
  const ready = awaitingFirstDispatch(d.mainLocal, d.binding);
  const details = awarenessCard(d.binding, t, d, !ready);
  if (!ready) return details;
  const a = d.binding.awareness;
  const waiting = d.binding.fullSpecInjectedEpoch < d.binding.bindingEpoch;
  const showCheck = waiting || Boolean(a?.hookIssue) || Boolean(a?.noticeId && !Number.isFinite(a?.acknowledgedMs));
  const hint = waiting && !a?.hookIssue ? cliDeliveryHint(a) : null;
  return v_flex().id("pair-first-dispatch").gap(6).p(10).rounded(8).bg(t.raised)
    .child(details || div().text_size(11.5).text_color(t.muted).child(tr("Confirmation unknown", "确认状态未知")))
    .child(div().text_size(12).child(waiting
      ? tr("Waiting for the next prompt hook", "已绑定，等待主会话的下一次提交钩子")
      : tr("Pair instructions returned to the CLI · Awaiting first dispatch", "已向 CLI 返回 Pair 提示，等待首次派单")))
    .when(Boolean(hint), (el) => el.child(div().text_size(11.5).text_color(t.muted).child(hint)))
    .child(h_flex().gap(6)
      .child(d.pill("pair-copy-dispatch", tr("Copy implementation request", "复制实施请求"), false, (_e, cx) => {
        cx.write_to_clipboard(tr(
          "Implement the agreed plan with the paired worker. Run h2 pair status --compact first. If bound and idle with no existing task, use h2 pair dispatch --stdin --compact with the decisions and acceptance criteria before editing locally. Have the worker investigate, implement and verify.",
          "请按已讨论的方案开始实施。先运行 h2 pair status --compact 确认 Pair 已绑定、空闲且没有已有任务，再用 h2 pair dispatch --stdin --compact 把方案决策和验收条件交给 Pair，由 Pair 探索、实现和自验。派单前请勿自行修改代码。",
        ));
        d.notice = tr("Copied. Paste into the main session when ready to implement.", "已复制。确认要实施时，粘贴到主会话并发送。");
        cx.notify();
      }))
      .when(showCheck, (el) => el.child(copyBindingCheckPill(d)))
      .child(d.pill("pair-task-refresh", tr("Refresh", "刷新"), false, (_e, cx) => refresh(d, cx))));
}

function busyOpLabel(op, phase) {
  if (op === "explore") {
    const map = {
      prepare_checkout: tr("Exploring · preparing checkout", "探查中 · 准备工作区"),
      ensure_worker: tr("Exploring · starting Pair", "探查中 · 启动 Pair"),
      snapshot_before: tr("Exploring · snapshotting worktree", "探查中 · 采集工作区快照"),
      running_worker: tr("Exploring · investigating repo", "探查中 · 正在探查代码"),
      snapshot_after: tr("Exploring · verifying read-only", "探查中 · 校验只读状态"),
    };
    return map[phase] || tr("Exploring…", "正在探查…");
  }
  if (op === "dispatch") {
    const map = {
      preparing: tr("Dispatching · preparing task", "派发中 · 准备任务"),
      running_worker: tr("Dispatching · Pair running", "派发中 · Pair 执行中"),
    };
    return map[phase] || tr("Dispatching…", "正在派发…");
  }
  return phase ? `${op} · ${phase}` : String(op);
}

function busyOpCard(d, t) {
  const b = d.binding;
  if (!b?.busyOp) return null;
  const sec = Number.isFinite(b.busyElapsedMs) && b.busyElapsedMs >= 1000 ? ` · ${Math.round(b.busyElapsedMs / 1000)}s` : "";
  const card = h_flex()
    .id("pair-busy-op")
    .items_center()
    .justify_between()
    .gap(8)
    .px(10)
    .py(7)
    .rounded(8)
    .bg("#3b82f618")
    .border_1()
    .border_color("#3b82f655")
    .child(div().flex_1().min_w(0).text_size(11.8).text_color("#3b82f6").child(`${busyOpLabel(b.busyOp, b.busyPhase)}${sec}`));
  if (typeof d.doSimpleAction === "function" && d.mainLocal) {
    card.child(
      d.pill("pair-busy-reset", tr("Cancel & Reset", "中断并重置"), false, (_e, cx) => {
        d.doSimpleAction(cx, "reset", ["reset", "--main", d.mainLocal], tr("Pair operation cancelled and reset.", "已中断当前操作并重置 Pair。"));
      }),
    );
  }
  return card;
}

function render(d, t) {
  const b = d.binding, rec = latest(b);
  const busyCard = busyOpCard(d, t);
  if (!rec?.id) {
    if (d.manualCliMain) return null;
    const startup = workerStartupCard(d, t);
    const first = firstDispatchCard(d, t);
    if (!startup && !busyCard) return first;
    return v_flex().id("pair-startup-wrap").gap(6)
      .when(Boolean(busyCard), (el) => el.child(busyCard))
      .when(Boolean(startup), (el) => el.child(startup))
      .when(Boolean(first), (el) => el.child(first));
  }
  const task = current(b);
  const phase = task?.phase || (rec.status === "merged" && rec.landed?.worktreeApplied ? "applied" : rec.status);
  const meta = statusMeta(phase);
  const allowed = (name) => !d.taskStale && task?.nextActions?.includes(name);
  const line = (text, color = t.muted) => div().min_w(0).text_size(11.5).text_color(color).child(text);
  const row = () => h_flex().flex_wrap().gap(5).items_center();
  const field = (input, id) => Input.new(input).id(id).w_full().h(27).px(7).rounded(5).border_1().border_color(t.border).text_color(t.foreground);
  const button = (id, label, action, primary = false) => d.pill(id, label, primary, (_e, cx) => act(d, cx, rec, action));
  const card = v_flex().id("pair-task").gap(6).p(10).min_w(0).rounded(8).border_1().border_color(t.border).bg(t.raised);
  if (busyCard) card.child(busyCard);
  if (!d.manualCliMain && b.awareness) card.child(awarenessCard(b, t, d, !unavailable(b)));
  const startup = startupInfo(b);
  if (startup) card.child(line(startup[0], startup[1]));
  if (startup && String(b.status || "").toLowerCase() === "error" && typeof d.doBind === "function") {
    card.child(h_flex().gap(6).child(d.pill("pair-retry-worker", tr("Retry worker start", "重试启动 Pair"), true, (_e, cx) => d.doBind(cx, "bind"))));
  }
  const title = rec.taskTitle || rec.id;
  card.child(h_flex().items_center().gap(7)
    .child(div().text_size(13).font_semibold().text_color(meta.color).child(meta.label))
    .child(div().flex_1().min_w(0).truncate().text_size(12).child(title))
    .child(d.pill("pair-task-refresh", tr("Refresh", "刷新"), false, (_e, cx) => {
      if (!d.busy && !d.loading) refresh(d, cx);
    })));
  const staleVerify = rec.verify?.verifiedCommit && rec.candidate?.commit && rec.verify.verifiedCommit !== rec.candidate.commit;
  const verify = staleVerify ? null : rec.verify;
  if (staleVerify || (rec.receiptState === "superseded" && rec.status === "pending")) {
    card.child(line(tr("Candidate changed. Recheck the current SHA before merging.",
      "候选提交已变化，请重新验收当前 SHA 后再合入。"), "#f59e0b"));
  }
  const running = rec.status === "dispatching";
  const elapsed = Number.isFinite(rec.elapsedMs) && rec.elapsedMs >= 0
    ? (rec.elapsedMs < 1000 ? rec.elapsedMs + " ms" : (rec.elapsedMs / 1000).toFixed(1) + " s") : "";
  const check = rec.workerCheck ? tr("Worker check · ", "Pair 自验 · ") + ({
    passed: tr("Passed", "通过"), failed: tr("Failed", "失败"), skipped: tr("Skipped", "跳过")
  }[rec.workerCheck.status] || tr("Unknown", "未知")) : "";
  const independent = verify ? tr("Core check · ", "独立验证 · ") + (verify.ok === true
    ? tr("Verified", "验证通过") : verify.ok === false ? tr("Failed", "未通过") : tr("Unknown", "未知")) :
    check && !running ? tr("No independent check", "无独立验证记录") : "";
  const receipt = ({
    not_submitted: tr("Prompt not sent", "任务未发送"),
    received: tr("Receipt received", "已收回执"),
    invalid: tr("Invalid receipt", "回执无效"),
    superseded: tr("Previous evidence archived", "旧候选证据已归档"),
    stale: tr("Stale receipt", "回执不属本次派单"),
    echo: tr("Template echo", "仅回显了回执模板"),
    missing: tr("Missing receipt", "未收到回执"),
  })[rec.receiptState];
  const missing = !check && !verify && !running && !rec.byMain && !receipt
    ? tr("No worker report", "Pair 未报告验证结果") : "";
  const review = rec.byMain ? tr("Main takeover", "主会话接管") :
    rec.reviewSkippedReason ? tr("Review skipped", "审查已跳过") :
    rec.review?.verdict === "approved" ? tr("Review approved", "审查通过") :
    rec.review?.verdict === "changes_requested" ? tr("Changes requested", "审查要求返工") :
    rec.review?.verdict === "error" ? tr("Reviewer error", "审查进程异常") : running ? "" : tr("No review", "未审查");
  card.child(line([d.machine || tr("Local", "本机"), rec.id, task && tr("Round ", "第 ") + task.round + tr("", " 轮"), elapsed, receipt, missing, review].filter(Boolean).join(" · ")));
  if (check || independent) card.child(line([check, independent].filter(Boolean).join(" · "), verify?.ok === false || rec.workerCheck?.status === "failed" ? "#f97316" : t.muted));
  if (task && b.subLive && b.subAddr && b.subAddr === rec.subAddr) {
    const requested = b.spec?.model || b.requestedModel;
    const observed = b.subModel;
    const source = observed?.source === "cli_status_bar" ? tr("CLI status bar", "CLI 状态栏")
      : observed?.source === "acp_config" ? tr("Agent config", "智能体配置") : "";
    if (requested || (source && observed?.model)) card.child(line([
      requested && tr("Requested ", "请求模型 ") + requested,
      source && observed?.model && source + " · " + observed.model,
    ].filter(Boolean).join("  /  ")));
  }
  if (rec.landed?.landedCommit && phase === "merged") card.child(line(rec.landed.landedCommit));
  if (b.takeover || allowed("takeover") || allowed("live")) {
    const dir = task?.execCwd || rec.worktree;
    if (dir) card.child(line((d.machine || tr("Local", "本机")) + " · " + dir));
  }
  if (b.takeover && (b.subLive || b.reviewerLive)) {
    card.child(line(tr("Expand the main session in Agents to read the worker or reviewer chat.", "在「智能体」中展开主会话，选择 Pair 或审查员查看对话。")));
  }
  if (rec.candidate && phase === "pending") card.child(line((rec.candidate.targetBranch || "") + " ← " + rec.candidate.commit));
  const providerRepos = Object.entries(rec.candidate?.providerRepos || {});
  if (providerRepos.length) {
    if (b.cwd && rec.worktree) card.child(line(b.cwd + " ← " + rec.worktree));
    const state = phase === "merged" ? tr("Integrated", "已合入")
      : phase === "rolled_back" ? tr("Rolled back", "已回滚")
      : phase === "manual_required" ? tr("Check receipt", "需核对回执") : tr("Candidate", "候选");
    for (const [id, repo] of providerRepos) {
      const remote = repo.location === "remote" || repo.location === "buildlink";
      const backend = repo.backend || (repo.location === "buildlink" ? "Buildlink" : "");
      const location = repo.location === "local" ? tr("Local", "本机")
        : remote ? [tr("Remote", "远端"), backend, repo.profile].filter(Boolean).join(" · ")
          : tr("Provider", "工作区");
      const changed = repo.commit !== repo.base;
      const range = [repo.base, changed && repo.commit].filter(Boolean).map(v => String(v).slice(0, 12)).join(" → ");
      card.child(line([location, id, range, changed ? state : tr("Unchanged", "无改动")].join(" · ")));
    }
    if (rec.priorEvidence?.length) card.child(line(tr("Prior candidate retained", "已保留变基前候选")));
  }
  if (rec.reviewSkippedReason) card.child(line(rec.reviewSkippedReason));
  if (!b.takeover && rec.review?.handoffToMain) card.child(line(tr("Review limit reached. Main can take over.", "已达审查上限，可由主会话接管。"), "#f59e0b"));
  if (rec.workerCheck?.summary) card.child(line(rec.workerCheck.summary));
  if (rec.status === "manual_required" && rec.summary) card.child(line(rec.summary, "#f97316"));
  if ((verify?.reason && !verify.ok) || verify?.changedFiles?.length) card.child(line([verify.reason, verify.changedFiles?.join(", ")].filter(Boolean).join(" · "), "#f97316"));
  if (rec.revertedUnhintedFiles?.length) card.child(line(tr("Reverted outside scope · ", "已撤销越界改动 · ") + rec.revertedUnhintedFiles.join(", "), "#f97316"));
  if (rec.unhintedFiles?.length) card.child(line(tr("Outside scope · ", "范围外改动 · ") + rec.unhintedFiles.join(", "), "#f97316"));
  for (const issue of rec.evidenceIssues || []) card.child(line(issue, "#ef4444"));
  if (b.pendingPermission || b.pendingQuestion || phase === "blocked") {
    const who = (d.machine ? d.machine + "/" : "") + (b.subAddr || rec.subAddr || "?");
    card.child(line([who, b.pendingPermission?.title, b.pendingQuestion?.title,
      ...(b.pendingQuestion?.questions || []).map((q) => q.question), !b.pendingQuestion && !b.pendingPermission && rec.summary].filter(Boolean).join(" · "), "#f59e0b"));
  } else if (["workspace_changed", "error", "verify_failed", "timeout"].includes(phase) && rec.summary) {
    card.child(line(String(rec.summary).slice(0, 380), "#f97316"));
  }
  if (b.takeover?.recoveryRef) card.child(line(tr("Recovery · ", "恢复引用 · ") + b.takeover.recoveryRef));
  for (const item of b.takeover?.findings || rec.review?.findings || []) {
    card.child(line([item.severity, item.file, item.line, item.message].filter(Boolean).join(" · "), "#f59e0b"));
  }
  if (d.taskStale || (b.activeTask && !task)) return card.child(line(stale(), "#f97316"));
  if (!task) return card.child(line(tr("Legacy Core · Inspect recent dispatches below.", "旧版 Core · 请在下方查看派发记录。")));
  const mp = d.mergePreflight?.id === rec.id ? d.mergePreflight : null;
  const rc = d.rebaseConflict?.id === rec.id ? d.rebaseConflict : null;
  if (mp) {
    const pf = mp.preflight || {};
    const ahead = Array.isArray(pf.aheadCommits) ? pf.aheadCommits : [];
    card.child(line(tr("Stale base preflight · ", "过期基线预检 · ") + tr(`${ahead.length} ahead commit(s)`, `目标分支领先 ${ahead.length} 个提交`) +
      (pf.cleanMergeable === false ? tr(" · conflicts predicted", " · 预计有冲突") : pf.cleanMergeable === true ? tr(" · clean trial merge", " · 试合并无冲突") : ""), "#f59e0b"));
    if (ahead.length) card.child(line(ahead.slice(0, 8).map((c) => [String(c.sha || "").slice(0, 8), c.subject].filter(Boolean).join(" ")).join(" · ")));
    if (pf.overlappingFiles?.length) card.child(line(tr("Overlapping files · ", "重叠文件 · ") + pf.overlappingFiles.join(", "), "#f59e0b"));
    if (pf.conflictFiles?.length) card.child(line(tr("Conflict files · ", "冲突文件 · ") + pf.conflictFiles.join(", "), "#f97316"));
    if (mp.reason) card.child(line(String(mp.reason), "#f97316"));
  }
  if (rc) {
    card.child(line(tr("Rebase conflict files · ", "变基冲突文件 · ") + (rc.files?.length ? rc.files.join(", ") : tr("(none listed)", "（未列出）")), "#f97316"));
    if (rc.recoveryRef) card.child(line(tr("Recovery ref · ", "恢复引用 · ") + rc.recoveryRef));
    const pf = rc.preflight || {};
    const rcAhead = Array.isArray(pf.aheadCommits) ? pf.aheadCommits : [];
    if (rcAhead.length) {
      card.child(line(tr("Target ahead · ", "目标领先 · ") + tr(`${rcAhead.length} commit(s)`, `${rcAhead.length} 个提交`), "#f59e0b"));
      card.child(line(rcAhead.slice(0, 8).map((c) => [String(c.sha || "").slice(0, 8), c.subject].filter(Boolean).join(" ")).join(" · ")));
    }
    if (pf.overlappingFiles?.length) card.child(line(tr("Overlapping files · ", "重叠文件 · ") + pf.overlappingFiles.join(", "), "#f59e0b"));
    if (pf.conflictFiles?.length) card.child(line(tr("Conflict files · ", "冲突文件 · ") + pf.conflictFiles.join(", "), "#f97316"));
  }
  const tabs = row();
  const v = d.taskDiff?.id === rec.id ? d.taskDiff : null;
  const tab = (mode, label, repo, i) => tabs.child(d.pill("pair-diff-" + mode + (repo ? "-" + i : ""), label,
    v?.mode === mode && v.repo === repo, (_e, cx) => inspect(d, cx, rec, mode, repo)));
  if (rec.candidate && allowed("diff")) tab("candidate", tr("Cumulative diff", "累计差异"));
  if (allowed("attempt")) tab("attempt", tr("This round", "本轮差异"));
  if (allowed("live")) tab("live", tr("Live diff", "实时差异"));
  const repos = [...new Set([...(rec.externalRepos || []), ...(rec.externalPatches || []).map((p) => p.repo)])];
  if (repos.length) card.child(line(tr("Check external repositories separately", "外部仓库需另行核对"), "#f59e0b"));
  repos.forEach((repo, i) => {
    const batches = (rec.externalPatches || []).filter((p) => p.repo === repo);
    if (batches.length) tab("external", repo + " · " + batches.length, repo, i);
    else card.child(line(repo + tr(" · No attached evidence", " · 无附加材料")));
  });
  card.child(tabs);
  if (v) {
    if (v.repo) for (const p of (rec.externalPatches || []).filter((p) => p.repo === v.repo)) {
      card.child(line([p.source, p.base, (p.files || []).join(", "), p.sha256, p.truncated && tr("Truncated", "已截断")].filter(Boolean).join(" · ")));
    }
    card.child(div().id("pair-task-patch").bg(t.popover).p(6).rounded(5).text_size(11).text_color(v.error ? "#ef4444" : t.foreground)
      .child(v.loading ? tr("Loading…", "加载中…") : v.error || v.patch || tr("No changes", "无改动")));
    if (v.short) card.child(line(tr("Preview truncated. Inspect the full diff in h2.", "预览已截断，请使用 h2 查看完整差异。")));
  }
  if (d.busy) return card.child(line(tr("Working…", "处理中…")));
  const actions = row();
  if (allowed("merge")) actions.child(button("pair-merge", tr("Confirm merge", "确认合入"), "merge", true));
  if (allowed("rebase") || mp) actions.child(button("pair-rebase", tr("Rebase to latest", "变基到最新"), "rebase"));
  if (!providerRepos.length && !d.manualCliMain && !unavailable(b) && (rc || mp?.preflight?.cleanMergeable === false)) actions.child(button("pair-rebase-delegate", tr("Delegate conflicts", "交给 Pair 解冲突"), "rebase_delegate"));
  if (!d.manualCliMain && !unavailable(b) && allowed("reject")) actions.child(button("pair-reject", tr("Request edits", "退回修改"), "reject"));
  if (allowed("takeover")) actions.child(button("pair-takeover", tr("Take over checkout", "接管隔离工作区"), "takeover", true));
  if (allowed("rollback")) actions.child(d.pill("pair-task-rollback", tr("Preview rollback", "预览回滚"), false, (_e, cx) => d.doRollbackDispatch(cx, rec.id)));

  if (allowed("merged")) card.child(field(d.commitInput,"pair-manual-sha")).child(button("pair-merged", tr("Record manual merge", "登记手动合入"),"merged"));
  if (allowed("finish")) actions.child(button("pair-finish", tr("Finish and integrate", "完成并合入"), "finish", true));
  card.child(actions);
  if (allowed("steer")) card.child(field(d.steerInput,"pair-steer-text")).child(button("pair-steer", tr("Queue guidance", "追加指令"), "steer"));
  return card;
}

function isManagedWorkerWorktreePath(path) {
  if (typeof path !== "string" || !path.trim()) return false;
  const segs = path.trim().replace(/\\/g, "/").split("/").filter(Boolean);
  for (let i = 0; i < segs.length; i++) {
    const seg = segs[i];
    if (seg.startsWith("herdr2-wt-")) {
      if (seg.startsWith("herdr2-wt-provider-") || seg.startsWith("herdr2-wt-harness-")) return true;
      if (i >= 1 && (segs[i - 1] === "worktrees" || segs[i - 1] === "explore" || segs[i - 1] === "verify")
        && segs.slice(0, i - 1).some((p) => p === "pair" || p === "drove" || p.includes("herdr2"))) {
        return true;
      }
      if (i >= 2 && segs[i - 2] === "worktrees" && segs.slice(0, i - 2).includes("drove")) return true;
    }
    if (seg.startsWith("drove-") && i >= 1 && segs[i - 1].endsWith(".worktrees")) return true;
  }
  return false;
}

function buildTempWorktreeCloseSpec(d, wtPath) {
  const machine = d.machine || null;
  const rawSub = String(d.binding?.subAddr || "").trim();
  const subAddr = rawSub ? (machine && !rawSub.includes("/") ? `${machine}/${rawSub}` : rawSub) : null;
  const shortSub = subAddr ? subAddr.split("/").pop() : "";
  const mainFolder = String(d.binding?.cwd || d.mainCwd || "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  const mainSpaceName = mainFolder ? mainFolder.split("/").filter(Boolean).pop() || "" : "";
  const wtBranch = String(d.binding?.activeWorktreeBranch || "").trim();
  const rawMain = String(d.mainFull || d.mainLocal || "").trim();
  const mainAgentAddr = rawMain ? (machine && !rawMain.includes("/") ? `${machine}/${rawMain}` : rawMain) : null;
  return {
    mod: "worktree",
    kind: "dialog",
    key: `wt-close-temp-${machine ?? "local"}-${wtPath}`,
    width: 580,
    height: 580,
    props: {
      action: "close",
      space: null,
      worktreeSpaceId: null,
      worktreeName: shortSub ? `${d.binding?.spec?.agent || "sub"} (${shortSub})` : "",
      worktreeFolder: wtPath,
      worktreeBranch: wtBranch,
      mainSpaceId: null,
      mainSpaceName,
      mainFolder,
      machine,
      isSessionWorktree: false,
      isTempWorktree: true,
      subAgentAddr: subAddr,
      subAgents: [],
      mainAgentAddr,
      mainAgentName: "",
      deleteWorktree: true,
      deleteBranch: true,
    },
  };
}

async function unbind(d, cx, rec) {
  if (d.busy || d.loading) return;
  const last = latest(d.binding);
  if (d.taskStale || rec?.id !== last?.id || rec?.status !== last?.status) {
    await refresh(d, cx);
    d.error = stale();
    cx.notify();
    return;
  }
  if (d.binding?.activeDispatchId || d.binding?.takeover || (rec?.worktree && !rec.landed && !["done", "rolled_back"].includes(rec.status))) {
    if (current(d.binding)?.nextActions?.includes("rollback")) await d.doRollbackDispatch(cx, rec.id);
    d.error = [tr("Resolve pending edits before unbinding. To keep the worker use h2 pair unbind --keep-sub.",
      "请先处理未完成的修改再解绑。保留 Pair 可用 h2 pair unbind --keep-sub。"), d.error].filter(Boolean).join(" ");
    cx.notify();
    return;
  }
  const activeWt = String(d.binding?.activeWorktree || "").trim().replace(/\\/g, "/").replace(/\/+$/, "");
  if (activeWt && isManagedWorkerWorktreePath(activeWt) && typeof d.openTempWorktreeClose === "function") {
    d.openTempWorktreeClose(buildTempWorktreeCloseSpec(d, activeWt));
    return;
  }
  return d.doSimpleAction(cx, "unbind", ["unbind", "--main", d.mainLocal], tr("Unbound Pair.", "已解绑 Pair。"), true);
}

async function expand(d, cx, rec) {
    if (!rec?.id) return;
    if (d.expandedDispatchId === rec.id) {
      d.expandedDispatchId = null;
      cx.notify();
      return;
    }
    d.expandedDispatchId = rec.id;
    cx.notify();
    if ((rec.candidate || rec.patchFile || (rec.preRef && rec.postRef)) && !d.diffCache[rec.id]) {
      d.diffCache[rec.id] = { loading: true, patch: "" };
      cx.notify();
      try {
        const data = await d.callPair(["diff", "--main", d.mainLocal, "--dispatch-id", rec.id]);
        d.diffCache[rec.id] = { loading: false, patch: String(data?.patch || ""), truncated: Boolean(data?.truncated) };
      } catch (e) {
        d.diffCache[rec.id] = { loading: false, patch: "", error: String(e?.message || e) };
      }
      cx.notify();
    }
  }

export const taskUi = { unavailable, unbind, expand, worker, install, refresh, render, act, latest, current, awaitingFirstDispatch, resultText };
