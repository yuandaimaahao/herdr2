// Pair Reviewer UI: model-capability helpers, reviewer state hydration + CLI arg construction,
// the Reviewer configuration card, token telemetry, and dispatch-history rendering (incl. review
// verdict badges and findings). Extracted from main.js to keep the PairDialog module small.

import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input } from "gpui-base";
import { settings } from "herdr";
import { DEFAULT_ACP_ALIAS, filterCatalogModels } from "@herdr/shared/agent_catalog.js";
import { formatModelCountBadge, renderModelDropdownPanel } from "@herdr/shared/model_picker.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

export const ACP_PRESETS = ["codex", "claude", "agy", "cursor", "grok", "opencode", "qwen", "kimi", "copilot", "hermes", "glm", "zcode", "pi", "dsh", "trae", "qodercn", "codebuddy"];
export const CLI_PRESETS = ["claude", "codex", "agy", "cursor", "gemini", "opencode", "qwen", "kimi", "grok", "copilot", "zcode", "dsh", "pi", "kiro", "qoder", "qodercn", "codebuddy", "crush", "amp"];
const EFFORT_ORDER = ["low", "medium", "high", "xhigh", "max"];
const EFFORT_SUFFIXES = ["-extra-high", "-xhigh", "-high", "-medium", "-med", "-low", "-max", "-minimal", "-off"];
export const EFFORT_LABELS = () => ({
  "": tr("Default", "默认"),
  low: tr("Low", "低"),
  medium: tr("Med", "中"),
  high: tr("High", "高"),
  xhigh: tr("XHigh", "超高"),
  max: tr("Max", "最高"),
});
export const REVIEW_ROUND_CHOICES = [1, 2, 3, 4, 5];

function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

export function statusMeta(status) {
  switch (String(status ?? "ready").toLowerCase()) {
    case "dispatching":
      return { label: tr("Coding…", "编码中…"), color: "#3b82f6" };
    case "finishing":
      return { label: tr("Integrating…", "正在合入…"), color: "#06b6d4" };
    case "verifying":
      return { label: tr("Verifying…", "验证中…"), color: "#06b6d4" };
    case "reviewing":
      return { label: tr("Reviewing…", "审查中…"), color: "#06b6d4" };
    case "changes_requested":
      return { label: tr("Needs rework", "待复核完善"), color: "#f59e0b" };
    case "blocked":
      return { label: tr("Needs approval", "待确认"), color: "#f59e0b" };
    case "verify_failed":
      return { label: tr("Verify failed", "验证未通过"), color: "#f97316" };
    case "pending":
      return { label: tr("Awaiting merge", "待合入"), color: "#f59e0b" };
    case "applied":
      return { label: tr("Applied · Uncommitted", "已应用到工作区，尚未提交"), color: "#22c55e" };
    case "taken_over":
      return { label: tr("Main editing", "主会话修改中"), color: "#06b6d4" };
    case "done":
      return { label: tr("Completed", "已完成"), color: "#22c55e" };
    case "cancelled":
      return { label: tr("Cancelled", "已取消"), color: "#94a3b8" };
    case "merged":
      return { label: tr("Merged", "已合入"), color: "#22c55e" };
    case "rejected":
      return { label: tr("Returned for rework", "已退回返工"), color: "#f59e0b" };
    case "workspace_changed":
      return { label: tr("Checkout changed", "工作区已变化"), color: "#f97316" };
    case "rolled_back":
      return { label: tr("Rolled back", "已回滚"), color: "#94a3b8" };
    case "timeout":
      return { label: tr("Timed out", "超时中断"), color: "#ef4444" };
    case "error":
      return { label: tr("Error", "异常"), color: "#ef4444" };
    default:
      return { label: tr("Ready", "就绪"), color: "#22c55e" };
  }
}

export function formatCompactTokens(n) {
  const v = Number(n) || 0;
  if (v <= 0) return "0";
  if (v < 1000) return `${Math.round(v)}`;
  if (v < 1_000_000) return `${(v / 1000).toFixed(v < 10_000 ? 1 : 0)}k`;
  return `${(v / 1_000_000).toFixed(2)}M`;
}

/** Matches Rust `acp::model_has_embedded_effort`. */
export function modelHasEmbeddedEffort(model) {
  const lower = String(model ?? "").trim().toLowerCase();
  if (!lower || lower === "auto" || lower === "default" || lower === "default[]") return false;
  let slug = lower;
  const bracketIdx = lower.indexOf("[");
  if (bracketIdx >= 0 && lower.endsWith("]")) {
    const inner = lower.slice(bracketIdx + 1, -1);
    for (const entry of inner.split(",")) {
      const eq = entry.indexOf("=");
      if (eq < 0) continue;
      const k = entry.slice(0, eq).trim();
      const v = entry.slice(eq + 1).trim();
      if (
        (k === "effort" || k === "reasoning_effort" || k === "reasoning" || k === "thought" || k === "thought_level" || k === "thinking")
        && v && v !== "auto" && v !== "default"
      ) {
        return true;
      }
    }
    slug = lower.slice(0, bracketIdx).trim();
  }
  if (slug.endsWith("-fast")) slug = slug.slice(0, -5);
  if (slug.endsWith("-thinking")) return true;
  return EFFORT_SUFFIXES.some((suf) => slug.endsWith(suf));
}

/** Detects whether a model ID itself already encodes fast behavior (e.g. `*-fast` or `[fast=true]`). */
export function modelHasEmbeddedFast(model) {
  const lower = String(model ?? "").trim().toLowerCase();
  if (!lower || lower === "auto" || lower === "default") return false;
  let slug = lower;
  const bracketIdx = lower.indexOf("[");
  if (bracketIdx >= 0 && lower.endsWith("]")) {
    const inner = lower.slice(bracketIdx + 1, -1);
    for (const entry of inner.split(",")) {
      const eq = entry.indexOf("=");
      if (eq < 0) continue;
      const k = entry.slice(0, eq).trim();
      const v = entry.slice(eq + 1).trim();
      if (k === "fast" && v) return true;
    }
    slug = lower.slice(0, bracketIdx).trim();
  }
  return slug.endsWith("-fast");
}

function stripEffortAndFastSuffix(modelId) {
  let s = String(modelId ?? "").trim();
  const bracketIdx = s.indexOf("[");
  if (bracketIdx >= 0 && s.endsWith("]")) s = s.slice(0, bracketIdx).trim();
  if (s.toLowerCase().endsWith("-fast")) s = s.slice(0, -5);
  for (const suf of EFFORT_SUFFIXES) {
    if (s.toLowerCase().endsWith(suf)) {
      s = s.slice(0, -suf.length);
      break;
    }
  }
  return s;
}

export function resolvePairModelCapabilities(agent, selectedModel, catalog) {
  const rawKey = String(agent ?? "").trim().toLowerCase();
  const key = DEFAULT_ACP_ALIAS[rawKey] ?? rawKey;
  const entry = catalog?.[key] ?? catalog?.[rawKey] ?? null;
  const effectiveModel = String(selectedModel ?? "").trim() || String(entry?.defaultModel ?? "").trim();
  const isAgy = key === "agy" || key === "antigravity";

  // Effort capability
  const effortEmbedded = isAgy || modelHasEmbeddedEffort(effectiveModel);
  const modelEfforts = entry?.modelEfforts ?? {};
  const baseKey = stripEffortAndFastSuffix(effectiveModel).toLowerCase();
  let rawEfforts = [];
  if (baseKey && Array.isArray(modelEfforts[baseKey]) && modelEfforts[baseKey].length > 0) {
    rawEfforts = modelEfforts[baseKey];
  } else if (Array.isArray(entry?.efforts) && entry.efforts.length > 0) {
    rawEfforts = entry.efforts;
  } else if (!entry) {
    rawEfforts = ["low", "medium", "high", "xhigh"];
  }
  const normalizedEfforts = [];
  for (const e of rawEfforts) {
    const v = String(e ?? "").trim().toLowerCase();
    if (v && v !== "default" && !normalizedEfforts.includes(v)) normalizedEfforts.push(v);
  }
  normalizedEfforts.sort((a, b) => {
    const ia = EFFORT_ORDER.indexOf(a);
    const ib = EFFORT_ORDER.indexOf(b);
    return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib);
  });
  const efforts = normalizedEfforts.length > 0 ? normalizedEfforts : ["low", "medium", "high", "xhigh"];
  const disableEffort = effortEmbedded || (Boolean(entry) && normalizedEfforts.length === 0);
  const disabledEffortTip = isAgy
    ? tr("Antigravity models decide reasoning effort internally", "Antigravity 模型已自带思考强度，由模型本身决定，不可单独选择")
    : effortEmbedded
      ? tr("Selected model already encodes its reasoning effort", "当前模型已自带思考强度，由模型本身决定，不可单独选择")
      : tr("This agent/model does not expose an independent reasoning effort option", "当前 Agent / 模型不支持独立调节思考强度");

  // Fast capability
  const fastEmbedded = modelHasEmbeddedFast(effectiveModel);
  const agentSupportsFast = key === "codex";
  const disableFast = fastEmbedded || !agentSupportsFast;
  const disabledFastTip = fastEmbedded
    ? tr("Selected model already encodes Fast mode internally", "当前模型已自带 Fast 属性，由模型本身决定，不可单独切换")
    : tr("Fast mode is only independently configurable on supported agents (e.g. Codex)", "独立 Fast 加速模式仅支持具备该能力的 Agent / 模型（如 Codex）");

  return {
    effectiveModel,
    defaultModel: String(entry?.defaultModel ?? "").trim(),
    models: Array.isArray(entry?.models) ? entry.models : [],
    efforts,
    disableEffort,
    disabledEffortTip,
    effortEmbedded,
    disableFast,
    disabledFastTip,
    fastEmbedded,
  };
}

// ---------------------------------------------------------------------------
// Reviewer state (pure: hydration, heterogeneous default, CLI args, badge)
// ---------------------------------------------------------------------------

export function clampReviewRounds(n) {
  const v = Number(n);
  if (!Number.isFinite(v) || v <= 0) return 2; // unset/invalid -> default 2
  return Math.min(5, Math.max(1, Math.round(v)));
}

/** Hydrates PairDialog reviewer state from a sub-agent `spec` (off by default). */
export function hydrateReviewerState(spec, prev = {}) {
  const rev = spec?.reviewer;
  if (rev && rev.enabled !== false && String(rev.agent || "").trim()) {
    return {
      reviewerEnabled: true,
      reviewerAccess: rev.access === "restricted" ? "restricted" : "prompt",
      hadRestrictedReviewer: rev.access === "restricted",
      reviewerKind: String(rev.kind || "acp").toLowerCase() === "cli" ? "cli" : "acp",
      reviewerAgent: String(rev.agent || "claude"),
      reviewerModel: String(rev.model || ""),
      reviewerEffort: String(rev.effort || ""),
      hadReviewerModel: Boolean(String(rev.model || "").trim()),
      hadReviewerEffort: Boolean(String(rev.effort || "").trim()),
      reviewerFast: Boolean(rev.fast),
      reviewerMaxRounds: clampReviewRounds(rev.maxRounds),
    };
  }
  return {
    reviewerEnabled: false,
    reviewerAccess: "prompt",
    hadRestrictedReviewer: false,
    reviewerKind: String(prev.reviewerKind || "acp").toLowerCase() === "cli" ? "cli" : "acp",
    reviewerAgent: String(prev.reviewerAgent || "claude"),
    reviewerModel: String(prev.reviewerModel || ""),
    reviewerEffort: String(prev.reviewerEffort || ""),
    hadReviewerModel: false,
    hadReviewerEffort: false,
    reviewerFast: Boolean(prev.reviewerFast),
    reviewerMaxRounds: 2,
  };
}

/** Smart heterogeneous default: prefer a cross-vendor reviewer preset when none (or the same as the sub-agent) is set. */
export function pickHeterogeneousReviewerAgent(subAgent, currentReviewer) {
  const sub = String(subAgent || "").trim();
  const cur = String(currentReviewer || "").trim();
  if (cur && cur !== sub) return cur;
  return sub === "codex" ? "claude" : "codex";
}

/** Builds the reviewer CLI args for `h2 pair bind` / `config-set` (`--no-reviewer` when disabled). */
export function buildReviewerBindArgs(s, catalog, cliArgs = "") {
  if (!s?.reviewerEnabled) return ["--no-reviewer"];
  const revIsCli = s.reviewerKind === "cli";
  const caps = resolvePairModelCapabilities(s.reviewerAgent, s.reviewerModel, catalog);
  const args = [
    "--reviewer", String(s.reviewerAgent || "claude"),
    "--reviewer-kind", revIsCli ? "cli" : "acp",
    "--review-rounds", String(clampReviewRounds(s.reviewerMaxRounds)),
  ];
  // Omit the default on older CLIs. Explicit changes must survive rebinding.
  if (s.reviewerAccess === "restricted" || s.hadRestrictedReviewer) {
    args.push("--reviewer-access", s.reviewerAccess);
  }
  if (s.reviewerModel) args.push("--reviewer-model", s.reviewerModel);
  else if (s.hadReviewerModel) args.push("--reviewer-model", "");
  if (!caps.disableEffort) {
    if (s.reviewerEffort) args.push("--reviewer-effort", s.reviewerEffort);
    else if (s.hadReviewerEffort) args.push("--reviewer-effort", "");
  }
  if (!revIsCli && !caps.disableFast) args.push("--reviewer-fast", String(Boolean(s.reviewerFast)));
  if (revIsCli) {
    const extra = String(cliArgs ?? "").trim().split(/\s+/).filter(Boolean);
    if (extra.length > 0) for (const a of extra) args.push("--reviewer-arg", a);
    else args.push("--clear-reviewer-args");
  }
  return args;
}

/** Compact round/verdict badge for a dispatch history summary row. */
export function reviewBadgeInfo(review) {
  if (!review) return null;
  const round = Number(review.round) || 0;
  const max = Number(review.maxRounds) || 0;
  const verdict = String(review.verdict || "").toLowerCase();
  if (verdict === "approved") return { text: `✓ R${round}/${max}`, color: "#22c55e" };
  if (verdict === "changes_requested" && review.handoffToMain) return { text: `⚡ R${round}/${max}→Main`, color: "#ef4444" };
  if (verdict === "changes_requested") return { text: `⚠ R${round}/${max}`, color: "#f59e0b" };
  if (verdict === "error") return { text: `! R${round}/${max}`, color: "#94a3b8" };
  return null;
}

// ---------------------------------------------------------------------------
// Shared renderers
// ---------------------------------------------------------------------------

/** Generic model dropdown shared by the sub-agent and reviewer pickers. */
export function modelDropdown(t, { idPrefix, value, open, caps, customInput, onToggle, onPick, loading = false }) {
  const accent = t.accent ?? "#3b82f6";
  const triggerLabel = value
    ? value
    : caps.defaultModel
      ? `${tr("Default", "默认")} (${caps.defaultModel})`
      : tr("Default (agent choice)", "默认（跟随 Agent 配置）");
  const rawQuery = open ? String(customInput?.value?.() ?? "").trim() : "";
  const allModels = Array.isArray(caps.models) ? caps.models : [];
  const filteredCount = rawQuery ? filterCatalogModels(allModels, rawQuery).length : allModels.length;
  const countBadge = formatModelCountBadge({
    total: allModels.length,
    filtered: filteredCount,
    filtering: Boolean(rawQuery),
    loading,
    tr,
  });

  return v_flex()
    .gap(5)
    .child(
      h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(6)
        .child(div().text_size(12).text_color(t.muted).child(tr("Model", "选择模型")))
        .when(Boolean(countBadge), (el) =>
          el.child(div().id(`${idPrefix}-count`).text_size(10.8).text_color(t.dim).child(countBadge)),
        ),
    )
    .child(
      h_flex()
        .id(`${idPrefix}-trigger`)
        .w_full()
        .h(30)
        .px(10)
        .gap(8)
        .items_center()
        .justify_between()
        .rounded(7)
        .bg(t.raised)
        .border_1()
        .border_color(open || value ? accent : t.border)
        .text_size(12)
        .text_color(value ? t.foreground : t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .tooltip(triggerLabel)
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onToggle();
          cx.notify();
        })
        .child(div().flex_1().min_w(0).truncate().child(triggerLabel))
        .child(
          svg(open ? "mods/workspace-chrome/chevron-down.svg" : "mods/workspace-chrome/chevron-right.svg")
            .size(12)
            .flex_none()
            .text_color(t.muted),
        ),
    )
    .when(open, (dropEl) =>
      dropEl.child(
        renderModelDropdownPanel(t, {
          idPrefix,
          value,
          models: allModels,
          defaultModel: caps.defaultModel,
          accent,
          customInput,
          onPick,
          maxListHeight: 220,
          rowFontSize: 11.8,
          applyLabel: tr("OK", "确定"),
          loading,
          tr,
          withAlpha,
        }),
      ),
    );
}

/** Token telemetry row: sub-agent cumulative usage plus reviewer usage when present. */
export function renderUsageRow(d, t) {
  const b = d.binding ?? {};
  const hasUsage = Boolean(b.totalUsage) || (b.consecutiveFailures ?? 0) > 0;
  const revUsage = b.reviewerTotalUsage && typeof b.reviewerTotalUsage === "object" ? b.reviewerTotalUsage : null;
  const revHas = Boolean(revUsage) && (Number(revUsage.inputTokens || 0) + Number(revUsage.cachedReadTokens || 0) + Number(revUsage.outputTokens || 0) + Number(revUsage.contextUsed || 0)) > 0;
  if (!hasUsage && !revHas) return null;
  const u = b.totalUsage ?? {};
  const inp = Number(u.inputTokens || 0);
  const out = Number(u.outputTokens || 0);
  const cached = Number(u.cachedReadTokens || 0);
  const ctxUsed = Number(u.contextUsed || 0);
  const fails = Number(b.consecutiveFailures || 0);
  const totalIn = inp + cached;
  const cachePct = totalIn > 0 && cached > 0 ? ` (${Math.min(100, Math.round((cached / totalIn) * 100))}% cache)` : "";
  const usageText = (totalIn > 0 || out > 0)
    ? tr(`Sub-agent tokens: in ${formatCompactTokens(totalIn)}${cachePct} · out ${formatCompactTokens(out)}`, `副手累计 Token：输入 ${formatCompactTokens(totalIn)}${cachePct} · 输出 ${formatCompactTokens(out)}`)
    : ctxUsed > 0
      ? tr(`Sub-agent context window: ${formatCompactTokens(ctxUsed)}`, `副手当前上下文占用：${formatCompactTokens(ctxUsed)}`)
      : "";
  const rIn = revHas ? Number(revUsage.inputTokens || 0) + Number(revUsage.cachedReadTokens || 0) : 0;
  const rOut = revHas ? Number(revUsage.outputTokens || 0) : 0;
  const revText = revHas
    ? tr(`Reviewer tokens: in ${formatCompactTokens(rIn)} · out ${formatCompactTokens(rOut)}`, `审查员累计 Token：输入 ${formatCompactTokens(rIn)} · 输出 ${formatCompactTokens(rOut)}`)
    : "";
  return h_flex()
    .px(9)
    .py(6)
    .rounded(6)
    .bg(t.raised)
    .items_center()
    .justify_between()
    .gap(8)
    .text_size(11.4)
    .child(
      v_flex()
        .min_w(0)
        .gap(1)
        .when(Boolean(usageText), (s) => s.child(div().text_color(t.muted).child(usageText)))
        .when(Boolean(revText), (s) => s.child(div().text_color("#06b6d4").child(revText))),
    )
    .when(fails > 0, (s) =>
      s.child(
        div()
          .text_color(fails >= 2 ? "#ef4444" : "#f97316")
          .font_medium()
          .child(
            fails >= 2
              ? tr(`Circuit breaker: ${fails} consecutive failures`, `熔断告警：已连续失败 ${fails} 轮`)
              : tr(`${fails} recent failure`, `近期失败 ${fails} 轮`),
          ),
      ),
    );
}

/** Expanded review block: verdict summary + structured findings list. */
function reviewDetailBlock(t, review) {
  const badge = reviewBadgeInfo(review);
  return v_flex()
    .px(6)
    .py(4)
    .rounded(4)
    .bg(t.popover)
    .gap(2)
    .when(Boolean(badge), (s) =>
      s.child(
        div()
          .text_size(11)
          .font_medium()
          .text_color(badge.color)
          .child(`${badge.text} · ${String(review.summary || "").trim()}`),
      ),
    )
    .children(
      (Array.isArray(review.findings) ? review.findings : []).map((f, fi) => {
        const sev = String(f?.severity || "").toLowerCase();
        const color = sev === "blocker" ? "#ef4444" : sev === "minor" ? "#94a3b8" : "#f59e0b";
        const loc = f?.file ? ` ${f.file}${f.line ? `:${f.line}` : ""} — ` : " ";
        return div()
          .id(`pair-rev-finding-${fi}`)
          .text_size(10.8)
          .text_color(t.muted)
          .child(`[${sev || "major"}]${loc}${f?.message || ""}`)
          .when(Boolean(sev), (s) => s.text_color(color));
      }),
    );
}

/** Recent dispatches list with review verdict badges and expandable findings. */
export function renderHistorySection(d, t) {
  const history = Array.isArray(d.binding?.history) ? [...d.binding.history].reverse().slice(0, 4) : [];
  if (history.length === 0) return null;
  return v_flex()
    .gap(4)
    .child(div().text_size(12).text_color(t.muted).child(tr("Recent Dispatches (click to inspect Diff / Verify / Review)", "近期委派记录（点击展开 Diff / 验证 / 审查详情）")))
    .children(
      history.map((rec, i) => {
        const recMeta = statusMeta(rec.status === "merged" && rec.landed?.worktreeApplied ? "applied" : rec.status);
        const expanded = d.expandedDispatchId === rec.id;
        const dc = d.diffCache[rec.id];
        const patchPreview = dc?.patch ? String(dc.patch).slice(0, 1600) : "";
        const revBadge = reviewBadgeInfo(rec.review);
        return v_flex()
          .id(`pair-hist-wrap-${i}`)
          .rounded(6)
          .bg(t.raised)
          .border_1()
          .border_color(expanded ? (t.accent ?? t.border) : t.border)
          .child(
            h_flex()
              .id(`pair-hist-${i}`)
              .px(8)
              .py(5)
              .items_center()
              .justify_between()
              .gap(8)
              .text_size(11.6)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_click((_e, cx) => {
                d.toggleHistoryExpand(cx, rec);
              })
              .child(div().flex_1().min_w(0).truncate().child(rec.taskTitle || rec.id))
              .child(
                h_flex()
                  .flex_none()
                  .gap(6)
                  .items_center()
                  .when(Boolean(revBadge), (s) =>
                    s.child(
                      div()
                        .id(`pair-hist-rev-${i}`)
                        .px(3.5)
                        .py(0.5)
                        .rounded(4)
                        .bg(`${revBadge.color}22`)
                        .border_1()
                        .border_color(`${revBadge.color}55`)
                        .text_size(9.5)
                        .font_semibold()
                        .text_color(revBadge.color)
                        .child(revBadge.text),
                    ),
                  )
                  .child(div().text_color(t.muted).child(`${(rec.files || []).length}f`))
                  .child(div().text_color(recMeta.color).font_medium().child(recMeta.label)),
              ),
          )
          .when(expanded, (exp) =>
            exp.child(
              v_flex()
                .px(8)
                .pb(7)
                .gap(5)
                .border_t(1)
                .border_color(t.border)
                .text_size(11)
                .when(rec.status === "merged" && Boolean(rec.landed?.landedCommit) && !rec.landed?.worktreeApplied, (s) =>
                  s.child(div().text_color(t.muted).child(rec.landed.landedCommit)))
                .when(Boolean(rec.summary), (s) => s.child(div().pt(4).text_color(t.muted).child(rec.summary)))
                .when(Array.isArray(rec.unhintedFiles) && rec.unhintedFiles.length > 0, (s) =>
                  s.child(
                    div()
                      .text_color("#f97316")
                      .child(tr(`Out-of-scope files: ${rec.unhintedFiles.join(", ")}`, `越界修改文件：${rec.unhintedFiles.join(", ")}`)),
                  ),
                )
                .when(Boolean(rec.workerCheck), (s) =>
                  s.child(div().text_size(12).child(tr("Worker check · ", "副手自验 · ") +
                    [rec.workerCheck?.status, rec.workerCheck?.summary].filter(Boolean).join(" · "))))
                .when(Boolean(rec.verify), (s) =>
                  s.child(
                    div()
                      .px(6)
                      .py(4)
                      .rounded(4)
                      .bg(t.popover)
                      .text_color(rec.verify?.ok ? "#22c55e" : "#f97316")
                      .child(`${rec.verify?.ok ? "✓" : "✗"} ${rec.verify?.cmd || ""}${rec.verify?.output ? `\n${String(rec.verify.output).slice(0, 400)}` : ""}`),
                  ),
                )
                .when(Boolean(rec.review), (s) => s.child(reviewDetailBlock(t, rec.review)))
                .when(Boolean(dc?.loading), (s) => s.child(div().text_color(t.dim).child(tr("Loading diff…", "正在加载 Diff…"))))
                .when(Boolean(dc?.error), (s) => s.child(div().text_color("#ef4444").child(dc.error)))
                .when(Boolean(patchPreview), (s) =>
                  s.child(
                    div()
                      .px(6)
                      .py(4)
                      .rounded(4)
                      .bg(t.popover)
                      .text_color(t.muted)
                      .child(patchPreview),
                  ),
                )
                .when(Boolean(dc?.truncated || dc?.patch?.length > 1600), (s) =>
                  s.child(div().text_color(t.muted).child(tr("Preview shortened. Inspect with ", "预览已截短，请查看 ") + `h2 pair diff --id ${rec.id}`)),
                )
                .when(Boolean(rec.candidate?.commit), (s) =>
                  s.child(div().text_color(t.muted).child(`${rec.candidate.targetBranch} ← ${rec.candidate.commit}`)),
                )
                .when(Boolean((rec.landed || (!rec.worktree && rec.preRef) || (!d.binding?.activeTask && i === 0 && rec.candidate)) && rec.status !== "rolled_back"), (s) =>
                  s.child(
                    h_flex()
                      .gap(6)
                      .pt(2)
                      .child(
                        d.pill(`pair-hist-rb-${i}`, tr("Rollback This", "回滚此项"), false, (_e, cx) => {
                          d.doRollbackDispatch(cx, rec.id, false);
                        }),
                      )
                      .when(!rec.candidate && d.rollbackConflictId === rec.id, (f) =>
                        f.child(
                          d.pill(`pair-hist-rbf-${i}`, tr("Force Overwrite", "强制覆盖回滚"), true, (_e, cx) => {
                            d.doRollbackDispatch(cx, rec.id, true);
                          }, "#ef4444"),
                        ),
                      )
                      .when(d.rollbackForceConfirmId === rec.id, (f) =>
                        f.child(
                          d.pill(`pair-hist-rbc-${i}`, tr("Confirm Force", "确认强制回滚"), true, (_e, cx) => {
                            d.executeRollback(cx, rec.id, true);
                          }, "#ef4444"),
                        ),
                      ),
                  ),
                ),
            ),
          );
      }),
    );
}

/** The indented, bordered Reviewer configuration card shown when the reviewer toggle is on. */
export function renderReviewerConfigCard(d, t) {
  const accent = t.accent ?? "#3b82f6";
  const revIsCli = d.reviewerKind === "cli";
  const restricted = d.reviewerAccess === "restricted";
  const revCaps = resolvePairModelCapabilities(d.reviewerAgent, d.reviewerModel, d.catalog);
  const sameModelFamily = d.reviewerAgent === d.agent && (!d.reviewerModel || d.reviewerModel === d.model);
  const effortLabels = EFFORT_LABELS();
  const effortChoices = ["", ...revCaps.efforts];
  const revFastActive = !revCaps.disableFast && Boolean(d.reviewerFast);

  return v_flex()
    .id("pair-reviewer-card")
    .ml(12)
    .px(10)
    .py(9)
    .gap(8)
    .rounded(8)
    .bg(t.raised)
    .border_1()
    .border_color("#06b6d455")
    .child(
      h_flex()
        .items_center()
        .justify_between()
        .gap(6)
        .child(
          div()
            .text_size(12.5)
            .font_semibold()
            .text_color(t.foreground)
            .child(tr("Independent Reviewer Agent", "独立审查员 Agent")),
        )
        .child(
          div()
            .px(6)
            .py(1)
            .rounded(4)
            .bg("#06b6d422")
            .border_1()
            .border_color("#06b6d455")
            .text_size(9.5)
            .font_semibold()
            .text_color("#06b6d4")
            .child(restricted ? tr("Restricted ACP", "受限 ACP") : tr("Read-only by prompt", "按提示只读")),
        ),
    )
    .child(
      div()
        .text_size(11.2)
        .text_color(t.muted)
        .child(
          restricted
            ? tr("Requires ACP, sandbox and Linux bwrap. Protects both checkouts and denies non-read permission requests. Remote rights are separate.",
                "需启用 ACP 和沙盒，目标机器需支持 Linux bwrap。两个工作区只读，拒绝非读取权限请求。远端需单独授权。")
            : tr("Core checks local changes after review. Tools can still write files or affect remote services.",
                "审查后检查本地改动。工具仍能写入文件或影响远端服务。"),
        ),
    )
    .child(
      h_flex()
        .gap(6)
        .child(d.pill("pair-review-prompt", tr("Prompt + local checks", "按提示只读 · 本地修改检查"), !restricted, (_e, cx) => {
          d.reviewerAccess = "prompt";
          cx.notify();
        }))
        .child(d.pill("pair-review-restricted", tr("Restricted ACP", "受限 ACP"), restricted, (_e, cx) => {
          d.reviewerAccess = "restricted";
          cx.notify();
        })),
    )
    .child(
      v_flex()
        .gap(5)
        .child(div().text_size(11.8).text_color(t.muted).child(tr("Reviewer Execution Mode", "审查员运行形态")))
        .child(
          h_flex()
            .gap(6)
            .child(
              d.pill("pair-rev-kind-acp", tr("Headless ACP (Recommended)", "无头 ACP（推荐）"), !revIsCli, (_e, cx) => {
                d.reviewerKind = "acp";
                if (!ACP_PRESETS.includes(d.reviewerAgent)) {
                  d.selectReviewerAgent("claude");
                }
                cx.notify();
              }),
            )
            .child(
              d.pill("pair-rev-kind-cli", tr("Background CLI (PTY)", "后台 CLI（PTY）"), revIsCli, (_e, cx) => {
                d.reviewerKind = "cli";
                cx.notify();
              }),
            ),
        ),
    )
    .child(
      v_flex()
        .gap(5)
        .child(div().text_size(11.8).text_color(t.muted).child(revIsCli ? tr("Reviewer CLI Preset", "审查员 CLI 预设") : tr("Reviewer Preset", "审查员预设")))
        .child(
          h_flex()
            .flex_wrap()
            .gap(6)
            .children(
              (revIsCli ? CLI_PRESETS : ACP_PRESETS).map((preset) => {
                const inst = d.catalog?.[preset]?.installed;
                const label = inst ? `${preset} ●` : preset;
                return d.pill(`pair-rev-ag-${preset}`, label, d.reviewerAgent === preset, (_e, cx) => {
                  d.selectReviewerAgent(preset);
                  cx.notify();
                });
              }),
            ),
        )
        .when(sameModelFamily, (el) =>
          el.child(
            div()
              .text_size(10.5)
              .text_color("#f59e0b")
              .child(
                tr(
                  "Tip: Pick a different model family from sub-agent for cross-model review",
                  "建议选择与副手不同厂商的异构模型以提升交叉审查效果",
                ),
              ),
          ),
        ),
    )
    .child(
      modelDropdown(t, {
        idPrefix: "pair-rev-model",
        value: d.reviewerModel,
        open: d.reviewerModelPickerOpen,
        caps: revCaps,
        customInput: d.reviewerCustomModelInput,
        loading: Boolean(d.probingModels),
        onToggle: () => {
          d.reviewerModelPickerOpen = !d.reviewerModelPickerOpen;
          if (d.reviewerModelPickerOpen) d.reviewerCustomModelInput?.set_value?.("");
        },
        onPick: (m) => {
          d.selectReviewerModel(m);
          d.reviewerModelPickerOpen = false;
        },
      }),
    )
    .child(
      h_flex()
        .gap(10)
        .items_end()
        .child(
          v_flex()
            .flex_1()
            .min_w(0)
            .gap(5)
            .child(
              h_flex()
                .items_center()
                .gap(6)
                .child(div().text_size(11.8).text_color(revCaps.disableEffort ? t.dim : t.muted).child(tr("Reasoning Effort", "思考强度")))
                .when(revCaps.disableEffort, (el) =>
                  el.child(div().text_size(10.5).text_color(t.dim).child(tr("(decided by model)", "（由模型本身决定）"))),
                ),
            )
            .child(
              h_flex()
                .id("pair-rev-effort-group")
                .w_full()
                .h(26)
                .p(2)
                .gap(2)
                .items_center()
                .rounded(7)
                .border_1()
                .border_color(t.border)
                .bg(t.raised)
                .when(revCaps.disableEffort, (el) => el.opacity(0.35).tooltip(revCaps.disabledEffortTip))
                .children(
                  effortChoices.map((ef) => {
                    const active = !revCaps.disableEffort && d.reviewerEffort === ef;
                    return div()
                      .id(`pair-rev-ef-${ef || "def"}`)
                      .flex_1()
                      .min_w(0)
                      .h(20)
                      .px(4)
                      .flex()
                      .items_center()
                      .justify_center()
                      .rounded(5)
                      .bg(active ? accent : "#00000000")
                      .text_size(10.8)
                      .when(active, (s) => s.font_semibold())
                      .text_color(revCaps.disableEffort ? t.dim : (active ? (t.solid_foreground ?? "#ffffff") : t.muted))
                      .when(!revCaps.disableEffort, (el) =>
                        el
                          .cursor_pointer()
                          .when(!active, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                          .on_click((_e, cx) => {
                            d.reviewerEffort = ef;
                            cx.notify();
                          }),
                      )
                      .child(effortLabels[ef] ?? ef);
                  }),
                ),
            ),
        )
        .when(!revIsCli, (el) =>
          el.child(
            v_flex()
              .w(104)
              .flex_none()
              .gap(5)
              .child(div().text_size(11.8).text_color(revCaps.disableFast ? t.dim : t.muted).child(tr("Fast Mode", "Fast 加速")))
              .child(
                h_flex()
                  .id("pair-rev-fast-toggle")
                  .w_full()
                  .h(26)
                  .px(8)
                  .rounded(7)
                  .border_1()
                  .border_color(revFastActive ? accent : t.border)
                  .bg(revFastActive ? accent : t.raised)
                  .items_center()
                  .justify_center()
                  .text_size(11)
                  .when(revFastActive, (s) => s.font_semibold())
                  .text_color(revCaps.disableFast ? t.dim : (revFastActive ? (t.solid_foreground ?? "#ffffff") : t.muted))
                  .when(revCaps.disableFast, (fel) => fel.opacity(0.35).tooltip(revCaps.disabledFastTip))
                  .when(!revCaps.disableFast, (fel) =>
                    fel
                      .cursor_pointer()
                      .when(!revFastActive, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                      .on_click((_e, cx) => {
                        d.reviewerFast = !d.reviewerFast;
                        cx.notify();
                      }),
                  )
                  .child(revCaps.fastEmbedded ? tr("⚡ Built-in", "⚡ 模型自带") : "⚡ Fast"),
              ),
          ),
        ),
    )
    .when(revIsCli, (el) =>
      el.child(
        v_flex()
          .gap(5)
          .child(div().text_size(11.8).text_color(t.muted).child(tr("Reviewer Custom CLI Arguments (optional)", "审查员自定义 CLI 参数（可选）")))
          .child(
            Input.new(d.reviewerCustomArgsInput)
              .id("pair-rev-cli-args-input")
              .w_full()
              .h(26)
              .px(9)
              .rounded(7)
              .border_1()
              .border_color(t.input ?? t.border)
              .bg(t.raised)
              .text_size(11.5)
              .text_color(t.foreground),
          ),
      ),
    )
    .child(
      v_flex()
        .gap(5)
        .child(
          div()
            .text_size(11.8)
            .text_color(t.muted)
            .child(tr("Review + Fix Max Rounds", "审查+修复最大轮次")),
        )
        .child(
          h_flex()
            .id("pair-rev-rounds")
            .w_full()
            .h(26)
            .p(2)
            .gap(2)
            .items_center()
            .rounded(7)
            .border_1()
            .border_color(t.border)
            .bg(t.raised)
            .children(
              REVIEW_ROUND_CHOICES.map((n) => {
                const active = clampReviewRounds(d.reviewerMaxRounds) === n;
                const label = n === 2 ? tr("2 (Default)", "2（默认）") : String(n);
                return div()
                  .id(`pair-rev-round-${n}`)
                  .flex_1()
                  .min_w(0)
                  .h(20)
                  .px(4)
                  .flex()
                  .items_center()
                  .justify_center()
                  .rounded(5)
                  .bg(active ? accent : "#00000000")
                  .text_size(10.8)
                  .when(active, (s) => s.font_semibold())
                  .text_color(active ? (t.solid_foreground ?? "#ffffff") : t.muted)
                  .cursor_pointer()
                  .when(!active, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                  .on_click((_e, cx) => {
                    d.reviewerMaxRounds = n;
                    cx.notify();
                  })
                  .child(label);
              }),
            ),
        )
        .child(
          div()
            .text_size(10.5)
            .text_color(t.dim)
            .child(
              tr(
                "After max rounds, Main Agent takes over to fix 1 final pass without further review.",
                "默认 2 轮；超过最大轮次后由主 Agent 亲自接手修复一轮，不再继续审查。",
              ),
            ),
        ),
    );
}
