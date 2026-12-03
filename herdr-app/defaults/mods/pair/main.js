// 1-to-1 Master / Sub-Agent (Pair Mode) binding and management dialog.
// Main agent may be a CLI terminal (t*) or ACP session (a*); sub-agent may be headless ACP (a*, default) or background CLI PTY (t*).
// Props: { overlay, main }.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { terminals, focused, run, h2, props, closeOverlay, theme, settings, notify } from "herdr";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const ACP_PRESETS = ["codex", "claude", "agy", "cursor", "grok", "opencode", "qwen", "kimi", "copilot", "hermes", "glm", "zcode", "pi", "dsh", "trae"];
const CLI_PRESETS = ["claude", "codex", "agy", "cursor", "gemini", "opencode", "qwen", "kimi", "grok", "copilot", "zcode", "dsh", "pi", "kiro", "qoder", "crush", "amp"];
const EFFORT_ORDER = ["low", "medium", "high", "xhigh", "max"];
const EFFORT_SUFFIXES = ["-extra-high", "-xhigh", "-high", "-medium", "-med", "-low", "-max", "-minimal", "-off"];
const EFFORT_LABELS = () => ({
  "": tr("Default", "默认"),
  low: tr("Low", "低"),
  medium: tr("Med", "中"),
  high: tr("High", "高"),
  xhigh: tr("XHigh", "超高"),
  max: tr("Max", "最高"),
});
const PERMS = [
  { id: "approve-all", en: "Approve All (Sandbox)", zh: "全放行（配合沙盒）" },
  { id: "approve-reads", en: "Approve Reads", zh: "仅放行只读" },
  { id: "ask", en: "Ask Every Time", zh: "每次确认" },
];
const CLI_PERMS = [
  { id: "approve-all", en: "Auto-Approve (YOLO + Sandbox)", zh: "自主放行（YOLO + 沙盒）" },
  { id: "ask", en: "Interactive Confirm", zh: "交互确认" },
];

function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

function splitRemoteAddress(raw) {
  const s = String(raw ?? "").trim();
  const idx = s.lastIndexOf("/");
  if (idx > 0) {
    return { machine: s.slice(0, idx), local: s.slice(idx + 1) };
  }
  return { machine: null, local: s };
}

function qualifyAddress(localAddr, machine) {
  const s = String(localAddr ?? "").trim();
  if (!s || s.includes("/") || !machine) return s;
  return `${machine}/${s}`;
}

function statusMeta(status) {
  switch (String(status ?? "ready").toLowerCase()) {
    case "dispatching":
      return { label: tr("Coding…", "编码中…"), color: "#3b82f6" };
    case "blocked":
      return { label: tr("Needs approval", "待确认"), color: "#f59e0b" };
    case "verify_failed":
      return { label: tr("Verify failed", "验证未通过"), color: "#f97316" };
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

function formatCompactTokens(n) {
  const v = Number(n) || 0;
  if (v <= 0) return "0";
  if (v < 1000) return `${Math.round(v)}`;
  if (v < 1_000_000) return `${(v / 1000).toFixed(v < 10_000 ? 1 : 0)}k`;
  return `${(v / 1_000_000).toFixed(2)}M`;
}

function normalizeWsKey(cwd) {
  const s = String(cwd ?? "").trim().replace(/\\/g, "/");
  const stripped = s.replace(/\/+$/, "");
  return !stripped && s.startsWith("/") ? "/" : stripped;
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
  const key = String(agent ?? "").trim().toLowerCase();
  const entry = catalog?.[key] ?? null;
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

export default class PairDialog extends View {
  init(_props, cx) {
    const p = props() ?? {};
    const fallbackMain = typeof focused === "function" ? (focused()?.terminal || "") : "";
    const resolvedMain = p.main || p.terminal || p.source || fallbackMain || "";
    const { machine, local } = splitRemoteAddress(resolvedMain);
    this.machine = machine;
    this.mainLocal = local;
    this.mainFull = resolvedMain;
    this.loading = true;
    this.busy = null;
    this.error = null;
    this.notice = null;
    this.bound = false;
    this.binding = null;
    this.pairConfig = {};
    this.autoBindNew = false;
    this.mainCwd = "";
    this.hasWorkspaceOverride = false;
    this.expandedDispatchId = null;
    this.diffCache = {};
    this.rollbackConflictId = null;
    this.catalog = {};

    this.kind = "acp";
    this.agent = "codex";
    this.model = "";
    this.effort = "";
    this.fast = false;
    this.permissions = "approve-all";
    this.sandbox = true;
    this.autoCheckpoint = true;
    this.autoSyncContext = true;
    this.modelPickerOpen = false;

    this.customArgsInput = InputState.new({
      value: "",
      placeholder: tr("Optional custom CLI launch args (e.g. my-cli --yolo)…", "可选自定义 CLI 启动命令或附加参数…"),
    });

    this.customModelInput = InputState.new({
      value: "",
      placeholder: tr("Custom model ID…", "输入自定义模型 ID…"),
    });
    this.customModelInput.on("submit", (_e, cx) => {
      const val = String(this.customModelInput?.value?.() ?? "").trim();
      if (val) {
        this.selectModel(val);
        this.modelPickerOpen = false;
        cx.notify();
      }
    });

    this.handle = cx.focus_handle();
    this.handle.focus();

    cx.spawn(async (cx) => {
      await this.refresh(cx);
    });
  }

  selectAgent(preset) {
    if (this.agent === preset) return;
    this.agent = preset;
    this.model = "";
    this.effort = "";
    this.fast = false;
    this.modelPickerOpen = false;
    this.customModelInput?.set_value?.("");
  }

  selectModel(modelId) {
    const clean = String(modelId ?? "").trim();
    this.model = clean;
    this.customModelInput?.set_value?.(clean);
    const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
    if (caps.disableEffort) {
      this.effort = "";
    } else if (this.effort && !caps.efforts.includes(this.effort)) {
      this.effort = "";
    }
    if (caps.disableFast) {
      this.fast = false;
    }
  }

  async callPair(args, timeout = 30000) {
    const fullArgs = ["pair", ...args];
    if (this.machine) fullArgs.push("--on", this.machine);
    fullArgs.push("--json");
    const res = await h2(fullArgs, { timeout });
    let parsed = null;
    try {
      parsed = res?.stdout ? JSON.parse(res.stdout) : null;
    } catch {}
    if (res?.code !== 0) {
      const errMsg = parsed?.error?.message || String(res?.stderr || res?.stdout || "").trim() || tr("Command failed", "命令执行失败");
      throw new Error(errMsg);
    }
    return parsed ?? {};
  }

  async refresh(cx) {
    this.loading = true;
    this.error = null;
    cx?.notify?.();
    try {
      const [statusData, cfgData, probeRes] = await Promise.all([
        this.mainLocal ? this.callPair(["status", "--main", this.mainLocal]) : Promise.resolve({ bound: false }),
        this.callPair(["config"]).catch(() => ({})),
        h2(["drove", "probe", ...(this.machine ? ["--on", this.machine] : []), "--json"], { timeout: 15000 }).catch(() => null),
      ]);

      if (probeRes?.code === 0 && probeRes.stdout) {
        try {
          const probe = JSON.parse(probeRes.stdout);
          const list = Array.isArray(probe?.agents) ? probe.agents : [];
          const map = {};
          for (const a of list) {
            const id = String(a?.id ?? "").toLowerCase();
            if (!id) continue;
            const rawModelEffs = a?.modelEfforts && typeof a.modelEfforts === "object" ? a.modelEfforts : {};
            const modelEfforts = {};
            for (const [k, v] of Object.entries(rawModelEffs)) {
              if (Array.isArray(v)) {
                modelEfforts[String(k).toLowerCase()] = v.map((x) => String(x).trim().toLowerCase()).filter(Boolean);
              }
            }
            map[id] = {
              installed: Boolean(a.installed),
              models: Array.isArray(a.models) ? a.models.map((m) => String(m).trim()).filter(Boolean) : [],
              defaultModel: typeof a.defaultModel === "string" ? a.defaultModel.trim() : "",
              efforts: Array.isArray(a.efforts) ? a.efforts.map((e) => String(e).trim().toLowerCase()).filter(Boolean) : [],
              modelEfforts,
            };
          }
          this.catalog = map;
        } catch {}
      }

      this.bound = Boolean(statusData?.bound);
      this.binding = statusData?.binding ?? null;
      this.pairConfig = cfgData ?? {};
      this.autoBindNew = Boolean(cfgData?.autoBindNewSessions);
      const curTerm = terminals().find((x) => x.address === this.mainFull);
      this.mainCwd = String(this.binding?.cwd || curTerm?.cwd || "").trim();
      const normCwd = normalizeWsKey(this.mainCwd);
      const wsMap = cfgData?.workspaces && typeof cfgData.workspaces === "object" ? cfgData.workspaces : {};
      this.hasWorkspaceOverride = Boolean(
        normCwd && Object.keys(wsMap).some((k) => normalizeWsKey(k) === normCwd),
      );

      const spec = this.binding?.spec ?? statusData?.suggestedDefault ?? null;
      if (spec) {
        this.kind = String(spec.kind || "acp").toLowerCase() === "cli" ? "cli" : "acp";
        this.agent = String(spec.agent || "codex");
        this.model = String(spec.model || "");
        this.effort = String(spec.effort || "");
        this.fast = Boolean(spec.fast);
        this.permissions = String(spec.permissions || "approve-all");
        if (this.kind === "cli" && this.permissions === "approve-reads") {
          this.permissions = "ask";
        }
        this.sandbox = spec.sandbox !== false;
        this.autoCheckpoint = spec.autoCheckpoint !== false;
        this.autoSyncContext = spec.autoSyncContext !== false;
        this.customModelInput?.set_value?.(this.model);
        this.customArgsInput?.set_value?.(Array.isArray(spec.argv) ? spec.argv.join(" ") : "");
      }
      const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
      if (caps.disableEffort) this.effort = "";
      if (caps.disableFast) this.fast = false;
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.loading = false;
      cx?.notify?.();
    }
  }

  async doBind(cx, saveMode = "bind") {
    if (this.busy) return;
    this.busy = saveMode;
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
      const model = String(this.model ?? "").trim();
      const isCli = this.kind === "cli";
      const common = [
        "--kind", isCli ? "cli" : "acp",
        "--agent", this.agent,
        "--permissions", this.permissions,
        "--sandbox", String(this.sandbox),
        "--auto-checkpoint", String(this.autoCheckpoint),
        "--auto-sync-context", String(this.autoSyncContext),
      ];
      if (model) common.push("--model", model);
      if (!caps.disableEffort && this.effort) common.push("--effort", this.effort);
      if (!isCli && !caps.disableFast) common.push("--fast", String(Boolean(this.fast)));
      if (isCli) {
        const rawArgs = String(this.customArgsInput?.value?.() ?? "").trim();
        const extraArgs = rawArgs ? rawArgs.split(/\s+/).filter(Boolean) : [];
        if (extraArgs.length > 0) {
          for (const a of extraArgs) common.push("--arg", a);
        } else {
          common.push("--clear-args");
        }
      }

      const kindBadge = isCli ? " [CLI]" : "";
      const fastTag = !isCli && !caps.disableFast && this.fast ? " ⚡Fast" : "";
      if (saveMode === "save_default" || saveMode === true) {
        await this.callPair(["config-set", "--auto-bind", String(this.autoBindNew), ...common]);
        this.notice = tr("Saved as global default Pair sub-agent.", "已保存为全局默认副 Agent 配置。");
        if (typeof notify === "function") {
          notify({ title: tr("Pair Default Saved", "默认副手已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}`, level: "info" });
        }
      } else if (saveMode === "save_workspace" && this.mainCwd) {
        await this.callPair(["config-set", "--workspace", this.mainCwd, ...common]);
        this.notice = tr(`Saved default Pair sub-agent for ${this.mainCwd}.`, `已保存当前工作区 (${this.mainCwd}) 默认副手配置。`);
        if (typeof notify === "function") {
          notify({ title: tr("Workspace Pair Saved", "工作区默认副手已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}`, level: "info" });
        }
      } else {
        const bindArgs = ["bind", "--main", this.mainLocal, ...common];
        if (this.mainCwd) bindArgs.push("--cwd", this.mainCwd);
        const res = await this.callPair(bindArgs, 60000);
        const subTag = res?.subAddr ? ` [${res.subAddr}]` : "";
        if (typeof notify === "function") {
          notify({
            title: isCli ? tr("Paired CLI Sub-Agent", "已绑定 CLI 副 Agent") : tr("Paired ACP Sub-Agent", "已绑定 ACP 副 Agent"),
            body: `${this.mainFull} → ${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}${subTag}`,
            level: "info",
          });
        }
        closeOverlay(props()?.overlay);
        return;
      }
      await this.refresh(cx);
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  async toggleAutoBindNew(cx) {
    if (this.busy) return;
    const next = !this.autoBindNew;
    this.autoBindNew = next;
    cx.notify();
    try {
      await this.callPair(["config-set", "--auto-bind", String(next)]);
    } catch (e) {
      this.autoBindNew = !next;
      this.error = String(e?.message || e);
      cx.notify();
    }
  }

  async toggleHistoryExpand(cx, rec) {
    if (!rec?.id) return;
    if (this.expandedDispatchId === rec.id) {
      this.expandedDispatchId = null;
      cx.notify();
      return;
    }
    this.expandedDispatchId = rec.id;
    cx.notify();
    if (rec.preRef && rec.postRef && !this.diffCache[rec.id]) {
      this.diffCache[rec.id] = { loading: true, patch: "" };
      cx.notify();
      try {
        const d = await this.callPair(["diff", "--main", this.mainLocal, "--dispatch-id", rec.id]);
        this.diffCache[rec.id] = { loading: false, patch: String(d?.patch || "") };
      } catch (e) {
        this.diffCache[rec.id] = { loading: false, patch: "", error: String(e?.message || e) };
      }
      cx.notify();
    }
  }

  async doRollbackDispatch(cx, dispatchId = null, force = false) {
    if (this.busy) return;
    this.busy = "rollback";
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      const args = ["rollback", "--main", this.mainLocal];
      if (dispatchId) args.push("--dispatch-id", dispatchId);
      if (force) args.push("--force");
      const res = await this.callPair(args);
      this.rollbackConflictId = null;
      const msg = tr(
        `Rolled back dispatch ${res?.dispatchId || dispatchId || ""}${res?.surgical ? " (surgical)" : ""}.`,
        `已回滚派发 ${res?.dispatchId || dispatchId || ""}${res?.surgical ? "（增量保留其它修改）" : ""}。`,
      );
      this.notice = msg;
      if (typeof notify === "function") {
        notify({ title: tr("Pair Mode", "主从协同"), body: msg, level: "info" });
      }
      await this.refresh(cx);
    } catch (e) {
      const msg = String(e?.message || e);
      this.error = msg;
      if (msg.toLowerCase().includes("conflict") || msg.includes("--force")) {
        this.rollbackConflictId = dispatchId || "__latest__";
      }
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  async doSimpleAction(cx, action, args, successMsg, closeAfter = false) {
    if (this.busy) return;
    this.busy = action;
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      await this.callPair(args);
      this.notice = successMsg;
      if (typeof notify === "function") {
        notify({ title: tr("Pair Mode", "主从协同"), body: successMsg, level: "info" });
      }
      if (closeAfter) {
        closeOverlay(props()?.overlay);
        return;
      }
      await this.refresh(cx);
    } catch (e) {
      this.error = String(e?.message || e);
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  pill(id, label, active, onClick, accentColor = null) {
    const t = theme();
    const bg = active ? (accentColor || t.accent || t.selected) : t.raised;
    const fg = active ? (t.solid_foreground || "#ffffff") : t.foreground;
    return div()
      .id(id)
      .px(9)
      .h(26)
      .rounded(6)
      .flex()
      .items_center()
      .justify_center()
      .text_size(12)
      .cursor_pointer()
      .bg(bg)
      .text_color(fg)
      .border_1()
      .border_color(active ? bg : t.border)
      .hover((s) => s.bg(active ? bg : t.hover))
      .on_click(onClick)
      .child(label);
  }

  toggleRow(id, title, desc, checked, onToggle) {
    const t = theme();
    return h_flex()
      .id(id)
      .px(10)
      .py(7)
      .rounded(8)
      .bg(t.raised)
      .border_1()
      .border_color(t.border)
      .items_center()
      .justify_between()
      .gap(10)
      .cursor_pointer()
      .on_click(onToggle)
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(2)
          .child(div().text_size(12.5).text_color(t.foreground).child(title))
          .child(div().text_size(11.2).text_color(t.muted).child(desc)),
      )
      .child(
        h_flex()
          .w(30)
          .h(17)
          .p(2)
          .flex_none()
          .items_center()
          .when(checked, (s) => s.justify_end())
          .when(!checked, (s) => s.justify_start())
          .rounded(999)
          .bg(checked ? (t.accent ?? "#3b82f6") : t.popover)
          .border_1()
          .border_color(checked ? (t.accent ?? "#3b82f6") : t.border)
          .child(div().size(11).rounded(999).bg(checked ? "#ffffff" : t.dim)),
      );
  }

  renderModelDropdown(t, caps) {
    const accent = t.accent ?? "#3b82f6";
    const triggerLabel = this.model
      ? this.model
      : caps.defaultModel
        ? `${tr("Default", "默认")} (${caps.defaultModel})`
        : tr("Default (agent choice)", "默认（跟随 Agent 配置）");
    const rowCount = 1 + caps.models.length;
    const listH = Math.min(184, Math.max(30, rowCount * 27));

    return v_flex()
      .gap(5)
      .child(div().text_size(12).text_color(t.muted).child(tr("Model", "选择模型")))
      .child(
        h_flex()
          .id("pair-model-trigger")
          .w_full()
          .h(30)
          .px(10)
          .gap(8)
          .items_center()
          .justify_between()
          .rounded(7)
          .bg(t.raised)
          .border_1()
          .border_color(this.modelPickerOpen || this.model ? accent : t.border)
          .text_size(12)
          .text_color(this.model ? t.foreground : t.muted)
          .cursor_pointer()
          .hover((s) => s.bg(t.hover).text_color(t.foreground))
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .on_click((_e, cx) => {
            cx.stop_propagation();
            this.modelPickerOpen = !this.modelPickerOpen;
            cx.notify();
          })
          .child(div().flex_1().min_w(0).truncate().child(triggerLabel))
          .child(
            svg(this.modelPickerOpen ? "mods/workspace-chrome/chevron-down.svg" : "mods/workspace-chrome/chevron-right.svg")
              .size(12)
              .flex_none()
              .text_color(t.muted),
          ),
      )
      .when(this.modelPickerOpen, (dropEl) =>
        dropEl.child(
          v_flex()
            .id("pair-model-dropdown")
            .w_full()
            .p(6)
            .gap(6)
            .rounded(8)
            .bg(t.background ?? t.popover)
            .border_1()
            .border_color(t.border)
            .on_scroll_wheel((_e, cx) => cx.stop_propagation())
            .child(
              div()
                .id("pair-model-list")
                .w_full()
                .h(listH)
                .overflow_y_scrollbar()
                .child(
                  v_flex()
                    .w_full()
                    .min_w(0)
                    .gap(2)
                    .child(
                      h_flex()
                        .id("pair-model-opt-default")
                        .w_full()
                        .h(25)
                        .flex_none()
                        .px(8)
                        .gap(6)
                        .items_center()
                        .justify_between()
                        .rounded(5)
                        .bg(!this.model ? (withAlpha(accent, "1f") ?? t.selected ?? t.hover) : "#00000000")
                        .text_size(11.8)
                        .text_color(!this.model ? t.foreground : t.muted)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover).text_color(t.foreground))
                        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          this.selectModel("");
                          this.modelPickerOpen = false;
                          cx.notify();
                        })
                        .child(
                          div()
                            .flex_1()
                            .min_w(0)
                            .truncate()
                            .child(caps.defaultModel ? `${tr("Default", "默认")} (${caps.defaultModel})` : tr("Default (agent choice)", "默认（跟随 Agent 配置）")),
                        )
                        .when(!this.model, (ck) => ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent))),
                    )
                    .children(
                      caps.models.map((m, idx) => {
                        const picked = this.model === m;
                        return h_flex()
                          .id(`pair-model-opt-${idx}`)
                          .w_full()
                          .h(25)
                          .flex_none()
                          .px(8)
                          .gap(6)
                          .items_center()
                          .justify_between()
                          .rounded(5)
                          .bg(picked ? (withAlpha(accent, "1f") ?? t.selected ?? t.hover) : "#00000000")
                          .text_size(11.8)
                          .text_color(picked ? t.foreground : t.muted)
                          .cursor_pointer()
                          .hover((s) => s.bg(t.hover).text_color(t.foreground))
                          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                          .on_click((_e, cx) => {
                            cx.stop_propagation();
                            this.selectModel(m);
                            this.modelPickerOpen = false;
                            cx.notify();
                          })
                          .child(div().flex_1().min_w(0).truncate().child(m))
                          .when(picked, (ck) => ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent)));
                      }),
                    ),
                ),
            )
            .child(
              h_flex()
                .w_full()
                .min_w(0)
                .pt(5)
                .gap(6)
                .items_center()
                .border_t(1)
                .border_color(t.border)
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .child(
                  Input.new(this.customModelInput)
                    .id("pair-model-custom-input")
                    .flex_1()
                    .min_w(0)
                    .h(24)
                    .px(7)
                    .rounded(5)
                    .border_1()
                    .border_color(t.input ?? t.border)
                    .bg(t.raised)
                    .text_size(11.5)
                    .text_color(t.foreground),
                )
                .child(
                  div()
                    .id("pair-model-custom-ok")
                    .h(24)
                    .px(9)
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded(5)
                    .bg(t.raised)
                    .border_1()
                    .border_color(t.border)
                    .text_size(11)
                    .text_color(t.foreground)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover))
                    .on_click((_e, cx) => {
                      cx.stop_propagation();
                      const val = String(this.customModelInput?.value?.() ?? "").trim();
                      if (val) {
                        this.selectModel(val);
                        this.modelPickerOpen = false;
                        cx.notify();
                      }
                    })
                    .child(tr("OK", "确定")),
                ),
            ),
        ),
      );
  }

  renderEffortAndFastRow(t, caps) {
    const accent = t.accent ?? "#3b82f6";
    const effortLabels = EFFORT_LABELS();
    const effortChoices = ["", ...caps.efforts];
    const fastActive = !caps.disableFast && Boolean(this.fast);

    return h_flex()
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
              .child(div().text_size(12).text_color(caps.disableEffort ? t.dim : t.muted).child(tr("Reasoning Effort", "思考强度")))
              .when(caps.disableEffort, (el) =>
                el.child(
                  div()
                    .text_size(10.5)
                    .text_color(t.dim)
                    .child(tr("(decided by model)", "（由模型本身决定）")),
                ),
              ),
          )
          .child(
            h_flex()
              .id("pair-effort-group")
              .w_full()
              .h(28)
              .p(2)
              .gap(2)
              .items_center()
              .rounded(7)
              .border_1()
              .border_color(t.border)
              .bg(t.raised)
              .when(caps.disableEffort, (el) =>
                el.opacity(0.35).tooltip(caps.disabledEffortTip),
              )
              .children(
                effortChoices.map((ef) => {
                  const active = !caps.disableEffort && this.effort === ef;
                  return div()
                    .id(`pair-ef-${ef || "def"}`)
                    .flex_1()
                    .min_w(0)
                    .h(22)
                    .px(4)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(5)
                    .bg(active ? accent : "#00000000")
                    .text_size(11.2)
                    .when(active, (s) => s.font_semibold())
                    .text_color(caps.disableEffort ? t.dim : (active ? (t.solid_foreground ?? "#ffffff") : t.muted))
                    .when(!caps.disableEffort, (el) =>
                      el
                        .cursor_pointer()
                        .when(!active, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                        .on_click((_e, cx) => {
                          this.effort = ef;
                          cx.notify();
                        }),
                    )
                    .child(effortLabels[ef] ?? ef);
                }),
              ),
          ),
      )
      .child(
        v_flex()
          .w(104)
          .flex_none()
          .gap(5)
          .child(
            div()
              .text_size(12)
              .text_color(caps.disableFast ? t.dim : t.muted)
              .child(tr("Fast Mode", "Fast 加速")),
          )
          .child(
            h_flex()
              .id("pair-fast-toggle")
              .w_full()
              .h(28)
              .px(8)
              .rounded(7)
              .border_1()
              .border_color(fastActive ? accent : t.border)
              .bg(fastActive ? accent : t.raised)
              .items_center()
              .justify_center()
              .text_size(11.5)
              .when(fastActive, (s) => s.font_semibold())
              .text_color(caps.disableFast ? t.dim : (fastActive ? (t.solid_foreground ?? "#ffffff") : t.muted))
              .when(caps.disableFast, (el) =>
                el.opacity(0.35).tooltip(caps.disabledFastTip),
              )
              .when(!caps.disableFast, (el) =>
                el
                  .cursor_pointer()
                  .when(!fastActive, (s) => s.hover((h) => h.bg(t.hover).text_color(t.foreground)))
                  .tooltip(tr("Enable Fast mode for faster execution (uses more quota)", "开启 Fast 加速模式（速度更快，消耗更多额度）"))
                  .on_click((_e, cx) => {
                    this.fast = !this.fast;
                    cx.notify();
                  }),
              )
              .child(caps.fastEmbedded ? tr("⚡ Built-in", "⚡ 模型自带") : "⚡ Fast"),
          ),
      );
  }

  render(_cx) {
    const t = theme();
    const curTerm = terminals().find((x) => x.address === this.mainFull);
    const mainTitle = curTerm?.labels?.["herdr.name"] || curTerm?.name || this.mainFull || tr("Current Agent", "当前 Agent");
    const subAddrFull = this.binding?.subAddr ? qualifyAddress(this.binding.subAddr, this.machine) : null;
    const subLive = Boolean(this.binding?.subLive && subAddrFull);
    const st = statusMeta(this.binding?.status);
    const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
    const history = Array.isArray(this.binding?.history) ? [...this.binding.history].reverse().slice(0, 4) : [];
    const hasRollback = history.some((r) => Boolean(r?.preRef));

    return v_flex()
      .id("pair-dialog")
      .track_focus(this.handle)
      .w_full()
      .p(16)
      .gap(12)
      .bg(t.popover)
      .text_color(t.foreground)
      .on_mouse_down("left", (_e, cx) => {
        if (this.modelPickerOpen) {
          this.modelPickerOpen = false;
          cx.notify();
        }
      })
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          if (this.modelPickerOpen) {
            this.modelPickerOpen = false;
            cx.notify();
          } else {
            closeOverlay(props()?.overlay);
          }
        }
      })
      .child(
        h_flex()
          .items_center()
          .justify_between()
          .child(
            v_flex()
              .gap(2)
              .child(
                div()
                  .text_size(14.5)
                  .font_semibold()
                  .child(
                    this.kind === "cli"
                      ? tr("Pair Mode · CLI Sub-Agent", "主从双 Agent 协同（CLI 副手）")
                      : tr("Pair Mode · ACP Sub-Agent", "主从双 Agent 协同（ACP 副手）"),
                  ),
              )
              .child(
                div()
                  .text_size(11.8)
                  .text_color(t.muted)
                  .child(
                    this.kind === "cli"
                      ? tr(`Main session: ${mainTitle} · Sub-agent runs in background CLI PTY`, `主会话：${mainTitle} · 副 Agent 运行于后台静默 CLI 终端`)
                      : tr(`Main session: ${mainTitle} · Sub-agent runs as headless ACP`, `主会话：${mainTitle} · 副 Agent 运行于无头 ACP 会话`),
                  ),
              ),
          )
          .when(this.bound, (el) =>
            el.child(
              h_flex()
                .px(8)
                .h(22)
                .gap(5)
                .rounded(999)
                .items_center()
                .bg(`${st.color}22`)
                .border_1()
                .border_color(`${st.color}66`)
                .child(div().size(6).rounded(999).bg(st.color))
                .child(div().text_size(11.2).text_color(st.color).child(st.label)),
            ),
          ),
      )
      .when(Boolean(this.error), (el) =>
        el.child(
          div()
            .px(10)
            .py(7)
            .rounded(7)
            .bg("#ef444420")
            .border_1()
            .border_color("#ef444466")
            .text_size(12)
            .text_color("#ef4444")
            .child(this.error),
        ),
      )
      .when(Boolean(this.notice), (el) =>
        el.child(
          div()
            .px(10)
            .py(7)
            .rounded(7)
            .bg("#22c55e20")
            .border_1()
            .border_color("#22c55e55")
            .text_size(12)
            .text_color("#22c55e")
            .child(this.notice),
        ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(div().text_size(12).text_color(t.muted).child(tr("Sub-Agent Execution Mode", "副手运行形态")))
          .child(
            h_flex()
              .gap(6)
              .child(
                this.pill(
                  "pair-kind-acp",
                  tr("Headless ACP (Recommended)", "无头 ACP（推荐）"),
                  this.kind !== "cli",
                  (_e, cx) => {
                    this.kind = "acp";
                    if (!ACP_PRESETS.includes(this.agent)) {
                      this.selectAgent("codex");
                    }
                    cx.notify();
                  },
                ),
              )
              .child(
                this.pill(
                  "pair-kind-cli",
                  tr("Background CLI (PTY)", "后台 CLI（PTY）"),
                  this.kind === "cli",
                  (_e, cx) => {
                    this.kind = "cli";
                    if (this.permissions === "approve-reads") {
                      this.permissions = "ask";
                    }
                    cx.notify();
                  },
                ),
              ),
          ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(
            div()
              .text_size(12)
              .text_color(t.muted)
              .child(this.kind === "cli" ? tr("CLI Sub-Agent Preset", "选择 CLI 副 Agent 预设") : tr("ACP Sub-Agent Preset", "选择 ACP 副 Agent 预设")),
          )
          .child(
            h_flex()
              .flex_wrap()
              .gap(6)
              .children(
                (this.kind === "cli" ? CLI_PRESETS : ACP_PRESETS).map((preset) => {
                  const inst = this.catalog?.[preset]?.installed;
                  const label = inst ? `${preset} ●` : preset;
                  return this.pill(`pair-ag-${preset}`, label, this.agent === preset, (_e, cx) => {
                    this.selectAgent(preset);
                    cx.notify();
                  });
                }),
              ),
          ),
      )
      .child(this.renderModelDropdown(t, caps))
      .child(this.renderEffortAndFastRow(t, caps))
      .when(this.kind === "cli", (el) =>
        el.child(
          v_flex()
            .gap(5)
            .child(div().text_size(12).text_color(t.muted).child(tr("Custom CLI Arguments (optional)", "自定义 CLI 参数（可选）")))
            .child(
              Input.new(this.customArgsInput)
                .id("pair-cli-args-input")
                .w_full()
                .h(28)
                .px(9)
                .rounded(7)
                .border_1()
                .border_color(t.input ?? t.border)
                .bg(t.raised)
                .text_size(11.8)
                .text_color(t.foreground),
            ),
        ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(div().text_size(12).text_color(t.muted).child(tr("Permissions", "权限策略")))
          .child(
            h_flex()
              .flex_wrap()
              .gap(6)
              .children(
                (this.kind === "cli" ? CLI_PERMS : PERMS).map((pm) =>
                  this.pill(`pair-pm-${pm.id}`, tr(pm.en, pm.zh), this.permissions === pm.id, (_e, cx) => {
                    this.permissions = pm.id;
                    cx.notify();
                  }),
                ),
              ),
          ),
      )
      .child(
        v_flex()
          .gap(6)
          .child(
            this.toggleRow(
              "pair-tg-cp",
              tr("Auto Checkpoint & Diff", "派发前后自动快照与增量 Diff"),
              tr("Capture hidden Git Refs around every dispatch for clean review & 1-click rollback.", "每次委派自动记录隐藏 Git Ref，返回精准 Diff 并支持一键回滚。"),
              this.autoCheckpoint,
              (_e, cx) => { this.autoCheckpoint = !this.autoCheckpoint; cx.notify(); },
            ),
          )
          .child(
            this.toggleRow(
              "pair-tg-sync",
              tr("Auto Sync Main Context on First Turn", "首次委派自动同步主会话上下文"),
              tr("Distill recent main-agent decisions into the sub-agent on first dispatch.", "首次派发时自动蒸馏主会话近期设计结论，避免副手冷启动失忆。"),
              this.autoSyncContext,
              (_e, cx) => { this.autoSyncContext = !this.autoSyncContext; cx.notify(); },
            ),
          )
          .child(
            this.toggleRow(
              "pair-tg-sb",
              tr("OS Process Sandbox", "OS 级进程沙盒隔离"),
              tr("Isolate daemon secrets while keeping the current workspace writable.", "屏蔽敏感密钥与后台状态目录写入，同时保留当前工作区可写。"),
              this.sandbox,
              (_e, cx) => { this.sandbox = !this.sandbox; cx.notify(); },
            ),
          )
          .child(
            this.toggleRow(
              "pair-tg-autobind",
              tr("Auto-Bind New Main Sessions", "新开主会话自动绑定默认副手"),
              tr("Lazily bind your default sub-agent to new supported ACP & CLI sessions (spawns on first dispatch).", "新启动的受支持主会话自动关联默认副手（首次派发时按需拉起）。"),
              this.autoBindNew,
              (_e, cx) => { this.toggleAutoBindNew(cx); },
            ),
          ),
      )
      .when(Boolean(this.binding?.totalUsage || (this.binding?.consecutiveFailures ?? 0) > 0), (el) => {
        const u = this.binding?.totalUsage ?? {};
        const inp = Number(u.inputTokens || 0);
        const out = Number(u.outputTokens || 0);
        const cached = Number(u.cachedReadTokens || 0);
        const ctxUsed = Number(u.contextUsed || 0);
        const fails = Number(this.binding?.consecutiveFailures || 0);
        const totalIn = inp + cached;
        const cachePct = totalIn > 0 && cached > 0 ? ` (${Math.min(100, Math.round((cached / totalIn) * 100))}% cache)` : "";
        const usageText = (totalIn > 0 || out > 0)
          ? tr(`Sub-agent tokens: in ${formatCompactTokens(totalIn)}${cachePct} · out ${formatCompactTokens(out)}`, `副手累计 Token：输入 ${formatCompactTokens(totalIn)}${cachePct} · 输出 ${formatCompactTokens(out)}`)
          : ctxUsed > 0
            ? tr(`Sub-agent context window: ${formatCompactTokens(ctxUsed)}`, `副手当前上下文占用：${formatCompactTokens(ctxUsed)}`)
            : "";
        return el.child(
          h_flex()
            .px(9)
            .py(6)
            .rounded(6)
            .bg(t.raised)
            .items_center()
            .justify_between()
            .gap(8)
            .text_size(11.4)
            .when(Boolean(usageText), (s) => s.child(div().text_color(t.muted).child(usageText)))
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
            ),
        );
      })
      .when(history.length > 0, (el) =>
        el.child(
          v_flex()
            .gap(4)
            .child(div().text_size(12).text_color(t.muted).child(tr("Recent Dispatches (click to inspect Diff / Verify)", "近期委派记录（点击展开 Diff / 验证详情）")))
            .children(
              history.map((rec, i) => {
                const recMeta = statusMeta(rec.status);
                const expanded = this.expandedDispatchId === rec.id;
                const dc = this.diffCache[rec.id];
                const patchPreview = dc?.patch ? String(dc.patch).slice(0, 1600) : "";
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
                        this.toggleHistoryExpand(cx, rec);
                      })
                      .child(div().flex_1().min_w(0).truncate().child(rec.taskTitle || rec.id))
                      .child(
                        h_flex()
                          .flex_none()
                          .gap(6)
                          .items_center()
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
                        .when(Boolean(rec.summary), (s) => s.child(div().pt(4).text_color(t.muted).child(rec.summary)))
                        .when(Array.isArray(rec.unhintedFiles) && rec.unhintedFiles.length > 0, (s) =>
                          s.child(
                            div()
                              .text_color("#f97316")
                              .child(tr(`Out-of-scope files: ${rec.unhintedFiles.join(", ")}`, `越界修改文件：${rec.unhintedFiles.join(", ")}`)),
                          ),
                        )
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
                        .when(Boolean(dc?.loading), (s) => s.child(div().text_color(t.dim).child(tr("Loading diff…", "正在加载 Diff…"))))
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
                        .when(Boolean(rec.preRef && rec.status !== "rolled_back"), (s) =>
                          s.child(
                            h_flex()
                              .gap(6)
                              .pt(2)
                              .child(
                                this.pill(`pair-hist-rb-${i}`, tr("Rollback This", "回滚此项"), false, (_e, cx) => {
                                  this.doRollbackDispatch(cx, rec.id, false);
                                }),
                              )
                              .when(this.rollbackConflictId === rec.id, (f) =>
                                f.child(
                                  this.pill(`pair-hist-rbf-${i}`, tr("Force Overwrite", "强制覆盖回滚"), true, (_e, cx) => {
                                    this.doRollbackDispatch(cx, rec.id, true);
                                  }, "#ef4444"),
                                ),
                              ),
                          ),
                        ),
                    ),
                  );
              }),
            ),
        ),
      )
      .child(
        h_flex()
          .pt(4)
          .items_center()
          .justify_between()
          .gap(8)
          .child(
            h_flex()
              .gap(6)
              .when(subLive, (el) =>
                el.child(
                  this.pill("pair-act-peek", tr("Peek Sub-Agent", "查看副手"), false, () => {
                    closeOverlay(props()?.overlay);
                    run("terminal.peek", { terminal: subAddrFull });
                  }),
                ),
              )
              .when(this.bound && hasRollback, (el) =>
                el.child(
                  this.pill("pair-act-rb", tr("Rollback Last", "回滚上次"), false, (_e, cx) => {
                    this.doRollbackDispatch(cx, null, false);
                  }),
                ),
              )
              .when(this.rollbackConflictId === "__latest__", (el) =>
                el.child(
                  this.pill("pair-act-rbf", tr("Force Rollback", "强制回滚"), true, (_e, cx) => {
                    this.doRollbackDispatch(cx, null, true);
                  }, "#ef4444"),
                ),
              )
              .when(this.bound, (el) =>
                el.child(
                  this.pill("pair-act-reset", tr("Reset", "重置上下文"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "reset", ["reset", "--main", this.mainLocal], tr("Sub-agent context reset.", "已重置副手上下文。"));
                  }),
                ),
              )
              .when(this.bound, (el) =>
                el.child(
                  this.pill("pair-act-unbind", tr("Unbind", "解绑"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "unbind", ["unbind", "--main", this.mainLocal], tr("Unbound paired sub-agent.", "已解绑副 Agent。"), true);
                  }),
                ),
              ),
          )
          .child(
            h_flex()
              .gap(6)
              .when(Boolean(this.mainCwd), (el) =>
                el.child(
                  this.pill(
                    "pair-act-ws-def",
                    this.hasWorkspaceOverride ? tr("Update Dir Default", "更新本目录默认") : tr("Save Dir Default", "设为本目录默认"),
                    false,
                    (_e, cx) => {
                      this.doBind(cx, "save_workspace");
                    },
                  ),
                ),
              )
              .child(
                this.pill("pair-act-def", tr("Save Default", "设为默认"), false, (_e, cx) => {
                  this.doBind(cx, "save_default");
                }),
              )
              .child(
                this.pill(
                  "pair-act-bind",
                  this.busy === "bind"
                    ? tr("Binding…", "绑定中…")
                    : this.bound
                      ? tr("Update Pair", "更新副手")
                      : tr("Bind Sub-Agent", "绑定副手"),
                  true,
                  (_e, cx) => {
                    this.doBind(cx, "bind");
                  },
                ),
              ),
          ),
      );
  }
}
