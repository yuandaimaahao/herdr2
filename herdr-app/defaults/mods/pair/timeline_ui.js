// Pair task timeline and local human reply UI.
// Renders ordered task messages, mailbox metrics, collapsible older dispatches,
// and an explicit reply composer guarded against stale/remote/legacy/invalid states.
import { div } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { settings } from "herdr";
import { statusMeta, reviewBadgeInfo, formatCompactTokens } from "./reviewer_ui.js";

const tr = (en, zh) => String(settings()?.language || "").startsWith("zh") ? zh : en;
const latest = (b) => b?.history?.[b.history.length - 1] ?? null;
const isReplyableKind = (kind) => kind === "question" || kind === "proposal" || kind === "blocked";
const unavailable = (b) => ["shell", "fresh_fallback"].includes(b?.awareness?.launchSource);
const MAX_VISIBLE_MESSAGES = 4;
const MAX_COLLAPSED_TEXT = 220;

const KIND_META = {
  progress: () => ({ label: tr("Progress", "进展"), color: "#3b82f6" }),
  question: () => ({ label: tr("Question", "提问"), color: "#f59e0b" }),
  proposal: () => ({ label: tr("Proposal", "方案"), color: "#8b5cf6" }),
  blocked: () => ({ label: tr("Blocked", "阻塞"), color: "#ef4444" }),
  decision: () => ({ label: tr("Decision", "答复"), color: "#22c55e" }),
  ack: () => ({ label: tr("Ack", "确认"), color: "#06b6d4" }),
};

const STAGE_META = {
  developing: () => ({ label: tr("Developing", "开发中"), color: "#3b82f6" }),
  committing: () => ({ label: tr("Committing", "提交中"), color: "#06b6d4" }),
  waiting_build: () => ({ label: tr("Waiting build", "等待编译"), color: "#f59e0b" }),
  building: () => ({ label: tr("Building", "编译中"), color: "#3b82f6" }),
  restoring: () => ({ label: tr("Restoring", "恢复源码"), color: "#8b5cf6" }),
  waiting_device: () => ({ label: tr("Waiting device", "等待设备"), color: "#f59e0b" }),
  deploying: () => ({ label: tr("Deploying", "部署中"), color: "#06b6d4" }),
  testing: () => ({ label: tr("Testing", "测试中"), color: "#3b82f6" }),
  fixing: () => ({ label: tr("Fixing", "修复中"), color: "#f97316" }),
  ready_for_review: () => ({ label: tr("Ready for review", "待评审"), color: "#22c55e" }),
};

function stageMeta(stage) {
  if (!stage) return null;
  const fn = STAGE_META[stage];
  return fn ? fn() : { label: String(stage), color: "#94a3b8" };
}

function latestStage(messages) {
  const ordered = sortMessages(messages);
  for (let i = ordered.length - 1; i >= 0; i--) {
    if (ordered[i]?.kind === "progress" && ordered[i]?.stage) return ordered[i].stage;
  }
  return null;
}

function kindMeta(kind) {
  const fn = KIND_META[kind];
  return fn ? fn() : { label: String(kind || tr("Note", "消息")), color: "#94a3b8" };
}

function formatDuration(ms) {
  if (!Number.isFinite(ms) || ms < 0) return "";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  const totalSec = Math.round(ms / 1000);
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
}

function formatTime(ms) {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  try {
    return new Date(ms).toISOString().slice(11, 19) + " UTC";
  } catch {
    return "";
  }
}

function usageSummary(usage) {
  if (!usage || typeof usage !== "object") return "";
  const inp = Number(usage.inputTokens || 0) + Number(usage.cachedReadTokens || 0);
  const out = Number(usage.outputTokens || 0);
  const ctx = Number(usage.contextUsed || 0);
  if (inp > 0 || out > 0) {
    return tr(
      `Tokens in ${formatCompactTokens(inp)} · out ${formatCompactTokens(out)}`,
      `Token 入 ${formatCompactTokens(inp)} · 出 ${formatCompactTokens(out)}`,
    );
  }
  if (ctx > 0) {
    return tr(`Context ${formatCompactTokens(ctx)}`, `上下文 ${formatCompactTokens(ctx)}`);
  }
  return "";
}

function sortMessages(messages) {
  if (!Array.isArray(messages)) return [];
  return [...messages].sort((a, b) => {
    const seqA = Number.isFinite(a?.sequence) ? a.sequence : Number.MAX_SAFE_INTEGER;
    const seqB = Number.isFinite(b?.sequence) ? b.sequence : Number.MAX_SAFE_INTEGER;
    if (seqA !== seqB) return seqA - seqB;
    return (Number(a?.atMs) || 0) - (Number(b?.atMs) || 0);
  });
}

function isPendingMessage(mailbox, rec, msg) {
  if (!mailbox || !rec?.id || !msg?.messageId || !isReplyableKind(msg.kind)) return false;
  if (mailbox.dispatchId !== rec.id || mailbox.taskRev !== msg.taskRev) return false;
  return Array.isArray(mailbox.pending) && mailbox.pending.includes(msg.messageId);
}

/** Returns whether this UI session may submit an explicit reply to `msg`. */
export function canReplyToMessage(d, rec, msg) {
  const b = d?.binding;
  const mb = b?.mailbox;
  if (!d || !b || !d.bound || d.taskStale || d.manualCliMain || unavailable(b)) return false;
  if (d.machine) return false;
  if (!mb || mb.canReply !== true) return false;
  if (!rec?.id || rec.id !== latest(b)?.id) return false;
  if (!isPendingMessage(mb, rec, msg)) return false;
  if (d.replySubmittedIds?.[msg.messageId] === true) return false;
  return true;
}

/** Explains why a pending message is read-only when replies are blocked. */
export function replyBlockReason(d, rec, msg) {
  if (!isPendingMessage(d?.binding?.mailbox, rec, msg)) return null;
  if (d.replySubmittedIds?.[msg.messageId] === true) {
    return tr("Reply submitted. Refreshing…", "答复已提交，正在刷新…");
  }
  if (d.machine) return tr("Local sessions only", "仅限本机会话答复");
  if (d.manualCliMain) return tr("Manual CLI session is read-only", "手动 CLI 会话仅只读查看");
  if (d.taskStale) return tr("Task changed. Refresh before replying.", "任务已变化，请刷新后再答复。");
  if (!d.bound || !d.binding || unavailable(d.binding)) return tr("Binding unavailable", "绑定不可用");
  if (!d.binding.mailbox) return tr("Update Core to reply", "请更新 Core 后答复");
  if (d.binding.mailbox.canReply !== true) return tr("Reply unavailable in current state", "当前状态不可答复");
  return null;
}

/** Builds exact `h2 pair reply` CLI arguments, or throws with a user-facing error. */
export function buildReplyArgs(d, rec, msg, selectedOption, rawText) {
  if (!canReplyToMessage(d, rec, msg)) {
    throw new Error(replyBlockReason(d, rec, msg) || tr("Cannot reply to this message. Refresh and check again.", "无法答复该消息，请刷新后重试。"));
  }
  const options = Array.isArray(msg.options) ? msg.options.filter((o) => typeof o === "string" && o.length > 0) : [];
  const selected = typeof selectedOption === "string" && selectedOption.length > 0 ? selectedOption : "";
  if (selected && !options.includes(selected)) {
    throw new Error(tr("Select one of the listed options.", "请选择列出的选项之一。"));
  }
  if (msg.kind === "proposal" && options.length > 0 && !selected) {
    throw new Error(tr("Select an option before submitting a proposal reply.", "回复方案前必须选择一个选项。"));
  }
  const trimmed = String(rawText ?? "").trim();
  const text = trimmed || (msg.kind === "proposal" ? selected : "");
  if (!text) {
    throw new Error(tr("Enter a reply before submitting.", "提交前请输入答复内容。"));
  }
  return [
    "reply",
    "--main", d.mainLocal,
    "--id", rec.id,
    "--task-rev", String(msg.taskRev),
    "--reply-to", msg.messageId,
    ...(selected ? ["--selected", selected] : []),
    "--",
    text,
  ];
}

function ensureReplyState(d) {
  if (!d.replySelectedByMsg) d.replySelectedByMsg = Object.create(null);
  if (!d.replySubmittedIds) d.replySubmittedIds = Object.create(null);
  if (!d.timelineExpandedMsgs) d.timelineExpandedMsgs = {};
}

function changeTarget(d, id) {
  if (d.replyTargetId !== id) d.replyInput?.set_value?.("");
  d.replyTargetId = id;
  d.cancelledTarget = null;
}

export function resetReplyDraftForRefresh(d) {
  if (!d) return;
  const mb = d.binding?.mailbox;
  const scope = JSON.stringify([d.mainLocal, d.binding?.bindingEpoch, mb?.dispatchId, mb?.taskRev]);
  if (d.replyScope !== undefined && d.replyScope !== scope) {
    changeTarget(d, null);
    d.replySelectedByMsg = Object.create(null);
    d.replySubmittedIds = Object.create(null);
    d.timelineShowAllMessages = false;
  }
  d.replyScope = scope;
  const pending = Array.isArray(mb?.pending) ? mb.pending : [];
  if (d.replyTargetId && !pending.includes(d.replyTargetId)) {
    changeTarget(d, null);
  }
  if (d.replySubmittedIds) {
    for (const id of Object.keys(d.replySubmittedIds)) {
      if (!pending.includes(id)) delete d.replySubmittedIds[id];
    }
  }
}

export async function submitReply(d, cx, rec, msg) {
  if (d.busy || d.loading) return;
  ensureReplyState(d);
  let args;
  try {
    const selected = d.replySelectedByMsg[msg.messageId] || "";
    const text = d.replyTargetId === msg.messageId ? (d.replyInput?.value?.() ?? "") : "";
    args = buildReplyArgs(d, rec, msg, selected, text);
  } catch (e) {
    d.error = String(e?.message || e);
    d.errorFromRefresh = false;
    cx.notify();
    return;
  }
  d.busy = "reply";
  d.error = null;
  d.notice = null;
  d.errorFromRefresh = false;
  d.taskRead = (d.taskRead || 0) + 1;
  cx.notify();
  let failure = "";
  try {
    await d.callPair(args);
    d.replySubmittedIds[msg.messageId] = true;
    delete d.replySelectedByMsg[msg.messageId];
    if (d.replyTargetId === msg.messageId) {
      d.replyInput?.set_value?.("");
      d.replyTargetId = null;
    }
    d.notice = tr(
      "Reply recorded. Resume the worker explicitly if it is stopped.",
      "答复已记录。若 Pair 已停止，请主动恢复。",
    );
  } catch (e) {
    failure = [e?.message || String(e), e?.hint].filter(Boolean).join(" · ");
  } finally {
    if (typeof d.refreshTask === "function") {
      await d.refreshTask(cx);
    }
    if (failure) {
      d.error = [failure, d.taskStale && d.error].filter(Boolean).join(" · ");
    }
    d.busy = null;
    cx.notify();
  }
}

function renderMailboxMetrics(b, rec, t) {
  const mb = b?.mailbox;
  const elapsed = formatDuration(rec?.elapsedMs);
  const tokens = usageSummary(rec?.usage);
  const stage = stageMeta(latestStage(rec?.messages));
  const items = [];
  if (stage) {
    items.push({ label: tr(`Stage: ${stage.label}`, `阶段：${stage.label}`), color: stage.color });
  }
  if (mb) {
    if (Number.isFinite(mb.unresolved)) {
      items.push({
        label: tr(`Unresolved ${mb.unresolved}`, `未决 ${mb.unresolved}`),
        color: mb.unresolved > 0 ? "#f59e0b" : t.muted,
      });
    }
    const wait = formatDuration(mb.decisionWaitMs);
    if (wait && mb.decisionWaitMs > 0) {
      items.push({ label: tr(`Wait ${wait}`, `等待 ${wait}`), color: t.muted });
    }
    if (Number.isFinite(mb.reworkCount) && mb.reworkCount > 0) {
      items.push({ label: tr(`Rework ${mb.reworkCount}`, `返工 ${mb.reworkCount}`), color: "#f97316" });
    }
    if (Number.isFinite(mb.duplicateDispatches) && mb.duplicateDispatches > 0) {
      items.push({ label: tr(`Duplicates ${mb.duplicateDispatches}`, `重复派单 ${mb.duplicateDispatches}`), color: "#f97316" });
    }
  }
  if (elapsed) items.push({ label: elapsed, color: t.muted });
  if (tokens) items.push({ label: tokens, color: t.muted });
  if (items.length === 0) return null;
  return h_flex()
    .id("pair-timeline-metrics")
    .flex_wrap()
    .gap(8)
    .px(8)
    .py(4)
    .rounded(6)
    .bg(t.popover)
    .children(
      items.map((it) =>
        div().text_size(11).text_color(it.color).child(it.label),
      ),
    );
}

function renderVerificationCard(rec, t) {
  const spec = rec?.verification;
  const res = rec?.verificationResult;
  if (!spec && !res) return null;
  const ok = res?.ok === true;
  const color = !res ? "#f59e0b" : ok ? "#22c55e" : "#ef4444";
  const stateLabel = !res
    ? tr("Provider verification pending", "Provider 验证待核验")
    : ok
      ? tr("Provider verified", "Provider 验证通过")
      : tr("Provider verification failed", "Provider 验证未通过");
  const target = res?.target || spec?.target || "";
  const buildId = res?.evidence?.buildId || "";
  const reqList = Array.isArray(spec?.required) ? spec.required : [];
  const checks = res?.evidence?.checks && typeof res.evidence.checks === "object" ? res.evidence.checks : {};
  const header = [
    stateLabel,
    target ? tr(`target ${target}`, `目标 ${target}`) : "",
    buildId ? tr(`batch ${buildId}`, `批次 ${buildId}`) : "",
  ].filter(Boolean).join(" · ");
  const flags = res?.evidence
    ? [
        res.evidence.fresh ? tr("fresh", "最新") : tr("stale", "已过期"),
        res.evidence.sourceRestored ? tr("source restored", "源码已恢复") : tr("source not restored", "源码未恢复"),
      ].join(" · ")
    : "";
  const checkBadges = reqList.map((name) => {
    const val = checks[name] || tr("missing", "缺失");
    const c = val === "PASS" ? "#22c55e" : val === "missing" || val === "缺失" ? "#f59e0b" : "#ef4444";
    return { name, text: `${name}: ${val}`, color: c };
  });
  return v_flex()
    .id("pair-timeline-verification")
    .gap(3)
    .px(8)
    .py(5)
    .rounded(6)
    .bg(t.popover)
    .border_1()
    .border_color(ok ? "#22c55e55" : res ? "#ef444466" : "#f59e0b55")
    .child(div().text_size(11).font_medium().text_color(color).child(header))
    .when(Boolean(flags), (el) => el.child(div().text_size(10.5).text_color(t.muted).child(flags)))
    .when(checkBadges.length > 0, (el) =>
      el.child(
        h_flex()
          .flex_wrap()
          .gap(6)
          .children(checkBadges.map((b) => div().text_size(10.5).text_color(b.color).child(b.text))),
      ),
    )
    .when(Boolean(res?.reason), (el) =>
      el.child(div().text_size(10.5).text_color("#ef4444").child(String(res.reason))),
    );
}

function renderMessageCard(d, t, rec, msg, keyPrefix, interactive) {
  ensureReplyState(d);
  const km = kindMeta(msg.kind);
  const sm = msg.kind === "progress" ? stageMeta(msg.stage) : null;
  const time = formatTime(msg.atMs);
  const headerParts = [
    Number.isFinite(msg.sequence) ? `#${msg.sequence}` : "",
    Number.isFinite(msg.taskRev) ? `r${msg.taskRev}` : "",
    time,
    msg.replyTo ? `↩ ${msg.replyTo}` : "",
  ].filter(Boolean);

  const rawText = String(msg.text || "");
  const isLong = rawText.length > MAX_COLLAPSED_TEXT;
  const textKey = `${rec.id}:${msg.messageId || msg.sequence}`;
  const textExpanded = Boolean(d.timelineExpandedMsgs[textKey]);
  const displayText = isLong && !textExpanded ? `${rawText.slice(0, MAX_COLLAPSED_TEXT)}…` : rawText;

  const options = Array.isArray(msg.options) ? msg.options.filter((o) => typeof o === "string" && o.length > 0) : [];
  const mb = d.binding?.mailbox;
  const pending = isPendingMessage(mb, rec, msg);
  const canReply = interactive && canReplyToMessage(d, rec, msg);
  const blockReason = interactive && pending && !canReply ? replyBlockReason(d, rec, msg) : null;
  const selectedDraft = d.replySelectedByMsg[msg.messageId] || "";
  const isDraftOpen = canReply && d.replyTargetId === msg.messageId;

  return v_flex()
    .id(`${keyPrefix}-msg-${msg.messageId || msg.sequence}`)
    .gap(4)
    .px(8)
    .py(6)
    .rounded(6)
    .bg(t.popover)
    .border_1()
    .border_color(pending ? "#f59e0b66" : t.border)
    .child(
      h_flex()
        .items_center()
        .justify_between()
        .gap(6)
        .child(
          h_flex()
            .items_center()
            .gap(6)
            .min_w(0)
            .child(div().text_size(10.5).font_semibold().text_color(km.color).child(km.label))
            .when(Boolean(sm), (sEl) =>
              sEl.child(div().text_size(10.2).font_medium().text_color(sm.color).child(`[${sm.label}]`)),
            )
            .child(div().text_size(10.5).text_color(t.dim).truncate().child(headerParts.join(" · "))),
        )
        .when(pending, (el) =>
          el.child(
            div()
              .text_size(10)
              .font_medium()
              .text_color("#f59e0b")
              .child(tr("Pending", "待答复")),
          ),
        ),
    )
    .when(Boolean(displayText), (el) =>
      el.child(div().text_size(11.4).text_color(t.foreground).child(displayText)),
    )
    .when(isLong, (el) =>
      el.child(
        h_flex().child(
          d.pill(
            `${keyPrefix}-expand-${msg.messageId || msg.sequence}`,
            textExpanded ? tr("Collapse", "收起") : tr("Show more", "展开全文"),
            false,
            (_e, cx) => {
              d.timelineExpandedMsgs[textKey] = !textExpanded;
              cx.notify();
            },
          ),
        ),
      ),
    )
    .when(Boolean(msg.selected) && !options.includes(msg.selected), (el) =>
      el.child(
        div()
          .text_size(10.8)
          .text_color("#22c55e")
          .child(tr(`Selected: ${msg.selected}`, `已选：${msg.selected}`)),
      ),
    )
    .when(options.length > 0, (el) =>
      el.child(
        h_flex()
          .flex_wrap()
          .gap(5)
          .children(
            options.map((opt, oi) => {
              const isRec = msg.recommended === opt;
              const isSel = msg.selected === opt;
              const isPicked = canReply && selectedDraft === opt;
              const tag = isSel
                ? tr(" (selected)", "（已选）")
                : isRec
                  ? tr(" (recommended)", "（推荐）")
                  : "";
              const label = `${opt}${tag}`;
              if (canReply) {
                return d.pill(
                  `${keyPrefix}-opt-${msg.messageId}-${oi}`,
                  label,
                  isPicked,
                  (_e, cx) => {
                    d.replySelectedByMsg[msg.messageId] = opt;
                    changeTarget(d, msg.messageId);
                    cx.notify();
                  },
                  isPicked ? "#8b5cf6" : null,
                );
              }
              return div()
                .id(`${keyPrefix}-opt-ro-${msg.messageId || msg.sequence}-${oi}`)
                .px(7)
                .py(2)
                .rounded(5)
                .border_1()
                .border_color(isSel ? "#22c55e88" : isRec ? "#8b5cf688" : t.border)
                .text_size(10.8)
                .text_color(isSel ? "#22c55e" : isRec ? "#8b5cf6" : t.muted)
                .child(label);
            }),
          ),
      ),
    )
    .when(Boolean(blockReason), (el) =>
      el.child(div().text_size(10.5).text_color(t.dim).child(blockReason)),
    )
    .when(canReply && !isDraftOpen, (el) =>
      el.child(
        h_flex().gap(6).child(
          d.pill(`${keyPrefix}-open-reply-${msg.messageId}`, tr("Reply", "答复"), false, (_e, cx) => {
            changeTarget(d, msg.messageId);
            cx.notify();
          }),
        ),
      ),
    )
    .when(isDraftOpen, (el) =>
      el.child(
        v_flex()
          .gap(5)
          .pt(2)
          .when(Boolean(d.replyInput), (iEl) =>
            iEl.child(
              Input.new(d.replyInput)
                .id(`pair-reply-input-${msg.messageId}`)
                .w_full()
                .h(27)
                .px(7)
                .rounded(5)
                .border_1()
                .border_color(t.border)
                .text_color(t.foreground),
            ),
          )
          .child(
            h_flex()
              .gap(6)
              .items_center()
              .child(
                d.pill(
                  `pair-reply-submit-${msg.messageId}`,
                  d.busy === "reply" ? tr("Submitting…", "提交中…") : tr("Submit reply", "提交答复"),
                  true,
                  (_e, cx) => submitReply(d, cx, rec, msg),
                ),
              )
              .child(
                d.pill(`pair-reply-cancel-${msg.messageId}`, tr("Cancel", "取消"), false, (_e, cx) => {
                  changeTarget(d, null);
                  delete d.replySelectedByMsg[msg.messageId];
                  d.cancelledTarget = msg.messageId;
                  cx.notify();
                }),
              ),
          ),
      ),
    );
}

function renderDispatchSummary(rec, t) {
  const revBadge = reviewBadgeInfo(rec.review);
  const elapsed = formatDuration(rec.elapsedMs);
  const tokens = usageSummary(rec.usage);
  const findings = Array.isArray(rec.review?.findings) ? rec.review.findings : [];
  const metaParts = [elapsed, tokens, revBadge?.text].filter(Boolean);
  return v_flex()
    .gap(3)
    .when(metaParts.length > 0, (el) =>
      el.child(div().text_size(10.8).text_color(t.muted).child(metaParts.join(" · "))),
    )
    .when(Boolean(rec.review?.summary), (el) =>
      el.child(div().text_size(10.8).text_color(t.muted).child(String(rec.review.summary).slice(0, MAX_COLLAPSED_TEXT))),
    )
    .when(findings.length > 0, (el) =>
      el.children(
        findings.slice(0, 5).map((f) =>
          div()
            .text_size(10.6)
            .text_color("#f59e0b")
            .child([f?.severity, f?.file ? `${f.file}${f.line ? `:${f.line}` : ""}` : "", f?.message].filter(Boolean).join(" · ")),
        ),
      ),
    )
    .when(Boolean(rec.summary), (el) =>
      el.child(div().text_size(10.8).text_color(t.dim).child(String(rec.summary).slice(0, MAX_COLLAPSED_TEXT))),
    );
}

/**
 * Renders the compact Pair task timeline:
 * - Mailbox metrics (unresolved, decision wait, rework, duplicates, elapsed, tokens)
 * - Latest dispatch messages with explicit local reply controls
 * - Collapsible older dispatches (phase, review, findings, result, messages)
 */
export function renderTimelineSection(d, t) {
  const b = d?.binding;
  const history = Array.isArray(b?.history) ? b.history : [];
  if (history.length === 0) return null;
  ensureReplyState(d);
  resetReplyDraftForRefresh(d);
  const cur = history[history.length - 1];
  const older = history.slice(0, -1).reverse();
  const curMessages = sortMessages(cur?.messages);
  const hasMailbox = Boolean(b?.mailbox);
  const hasOlderMessages = older.some((r) => Array.isArray(r?.messages) && r.messages.length > 0);
  if (!hasMailbox && curMessages.length === 0 && !hasOlderMessages && older.length === 0) {
    return null;
  }

  // Auto-open the reply box when there is exactly one actionable pending message and nothing is open.
  const pendingIds = curMessages.filter((m) => canReplyToMessage(d, cur, m)).map((m) => m.messageId);
  if (!d.replyTargetId && pendingIds.length === 1 && d.cancelledTarget !== pendingIds[0]) {
    d.replyTargetId = pendingIds[0];
  }

  const showAll = Boolean(d.timelineShowAllMessages);
  const hiddenCount = showAll ? 0 : Math.max(0, curMessages.length - MAX_VISIBLE_MESSAGES);
  const visibleMessages = showAll || hiddenCount === 0
    ? curMessages
    : curMessages.filter((m, idx) => idx >= curMessages.length - MAX_VISIBLE_MESSAGES || isPendingMessage(b?.mailbox, cur, m));

  const olderOpen = Boolean(d.timelineShowOlder);
  const metrics = renderMailboxMetrics(b, cur, t);
  const verificationCard = renderVerificationCard(cur, t);

  return v_flex()
    .id("pair-timeline")
    .gap(5)
    .p(9)
    .rounded(8)
    .bg(t.raised)
    .border_1()
    .border_color(t.border)
    .child(
      h_flex()
        .items_center()
        .justify_between()
        .gap(6)
        .child(div().text_size(12).font_medium().text_color(t.foreground).child(tr("Task timeline", "任务时间线")))
        .when(curMessages.length > MAX_VISIBLE_MESSAGES, (el) =>
          el.child(
            d.pill(
              "pair-timeline-toggle-all",
              showAll
                ? tr("Collapse messages", "收起消息")
                : tr(`Show all (${curMessages.length})`, `展开全部 (${curMessages.length})`),
              false,
              (_e, cx) => {
                d.timelineShowAllMessages = !showAll;
                cx.notify();
              },
            ),
          ),
        ),
    )
    .when(Boolean(metrics), (el) => el.child(metrics))
    .when(Boolean(verificationCard), (el) => el.child(verificationCard))
    .when(b.mailbox?.canResume === true && !d.machine && d.bound && !d.taskStale && !d.manualCliMain && b.mailbox.dispatchId === cur.id, (el) =>
      el.child(div().text_size(11).text_color(t.accent).child(tr(
        "Decisions recorded. Main can resume with", "答复已齐，主会话可恢复任务"
      ) + "  h2 pair resume --id " + cur.id + " --task-rev " + b.mailbox.taskRev)),
    )
    .when(visibleMessages.length > 0, (el) =>
      el.child(
        v_flex()
          .id("pair-timeline-messages")
          .gap(4)
          .children(visibleMessages.map((msg) => renderMessageCard(d, t, cur, msg, "pair-tl", true))),
      ),
    )
    .when(visibleMessages.length === 0 && hasMailbox, (el) =>
      el.child(div().text_size(11).text_color(t.dim).child(tr("No messages yet for this dispatch.", "当前派单暂无协作消息。"))),
    )
    .when(older.length > 0, (el) =>
      el.child(
        v_flex()
          .gap(4)
          .child(
            h_flex().child(
              d.pill(
                "pair-timeline-toggle-older",
                olderOpen
                  ? tr(`Hide older dispatches (${older.length})`, `收起历史派单 (${older.length})`)
                  : tr(`Older dispatches (${older.length})`, `历史派单 (${older.length})`),
                olderOpen,
                (_e, cx) => {
                  d.timelineShowOlder = !olderOpen;
                  cx.notify();
                },
              ),
            ),
          )
          .when(olderOpen, (oEl) =>
            oEl.children(
              older.map((rec, idx) => {
                const st = statusMeta(rec.status === "merged" && rec.landed?.worktreeApplied ? "applied" : rec.status);
                const msgs = sortMessages(rec.messages);
                return v_flex()
                  .id(`pair-tl-older-${idx}`)
                  .gap(4)
                  .p(7)
                  .rounded(6)
                  .bg(t.popover)
                  .border_1()
                  .border_color(t.border)
                  .child(
                    h_flex()
                      .items_center()
                      .justify_between()
                      .gap(6)
                      .child(div().text_size(11.2).font_medium().truncate().child(rec.taskTitle || rec.id))
                      .child(div().text_size(10.8).text_color(st.color).child(st.label)),
                  )
                  .child(renderDispatchSummary(rec, t))
                  .when(msgs.length > 0, (mEl) =>
                    mEl.children(msgs.map((msg) => renderMessageCard(d, t, rec, msg, `pair-tl-old-${idx}`, false))),
                  );
              }),
            ),
          ),
      ),
    );
}
