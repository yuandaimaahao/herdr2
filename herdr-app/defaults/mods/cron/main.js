import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, v_resizable, resizable_panel, InputState, Input, TextareaState, Textarea, TextView } from "gpui-base";
import { agents, terminals, panes, spaces, focused, theme, settings, h2, checking, run, notify, shared, setShared } from "herdr";
import {
  AGENT_CATALOG_KEY,
  CRON_DRAFT_KEY,
  CRON_AGENT_PRESETS,
  SCHEDULE_PRESETS,
  effortLabels,
  normalizeAgentCatalog,
  catalogForPreset,
  previewScheduleInput,
  buildCronPromptContext,
  formatTrashAge,
  formatDateTime,
  formatScheduleRule,
  formatJobNextRun,
  extractInitialScheduleInput,
  resolveFormScheduleRule,
  isManualScheduleInput,
  formatTaskCode,
  stripMachineAgentPreset,
  sanitizeCronOutputText,
  sanitizeCronPreviewText,
} from "./model.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const POLL_INTERVAL_MS = 5000;
const MAX_OUTPUT_CHARS = 24000;
const MIN_FORM_HEIGHT = 140;
const MAX_FORM_HEIGHT = 760;
const DEFAULT_FORM_HEIGHT = 360;
const MIN_TOP_HEIGHT = 110;
const MAX_TOP_HEIGHT = 680;
const DEFAULT_TOP_HEIGHT = 260;
const PURPLE = "#a855f7";

function withAlpha(hex, alphaHex) {
  if (typeof hex !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(hex)) return `${hex}${alphaHex}`;
  if (/^#[0-9a-fA-F]{8}$/.test(hex)) return `${hex.slice(0, 7)}${alphaHex}`;
  return null;
}

function activeSpaceContext() {
  const sList = typeof spaces === "function" ? spaces() : [];
  const foc = typeof focused === "function" ? focused() : null;
  const active = Array.isArray(sList)
    ? sList.find((s) => s?.id === foc?.space) ?? sList.find((s) => s?.active) ?? sList[0] ?? null
    : null;
  return {
    folder: typeof active?.folder === "string" ? active.folder : "",
    machine: typeof active?.machine === "string" && active.machine ? active.machine : null,
  };
}

function activeFocusedAgent() {
  const aList = typeof agents === "function" ? agents() : null;
  const liveAgents = Array.isArray(aList)
    ? aList.filter((a) => a?.address && a.status !== "ended" && a.state !== "ended")
    : null;
  const liveSet = liveAgents ? new Set(liveAgents.map((a) => a.address)) : null;

  const foc = typeof focused === "function" ? focused() : null;
  const termAddr = typeof foc?.terminal === "string" && foc.terminal.trim() ? foc.terminal.trim() : null;
  const agentAddr = typeof foc?.agent === "string" && foc.agent.trim() ? foc.agent.trim() : null;
  const selectedAddr = typeof shared === "function"
    ? (() => {
        const v = shared("agents.selected");
        return typeof v === "string" && v.trim() ? v.trim() : null;
      })()
    : null;

  if (liveSet) {
    // 1) Currently focused tab/pane is a live ACP or CLI agent.
    if (termAddr && liveSet.has(termAddr)) return termAddr;
    // 2) An agent is marked focused in the agents snapshot (and not overridden by a plain shell tab).
    if (!termAddr) {
      const focAgent = liveAgents.find((a) => a.focused);
      if (focAgent?.address) return focAgent.address;
      if (selectedAddr && liveSet.has(selectedAddr)) return selectedAddr;
      if (agentAddr && liveSet.has(agentAddr)) return agentAddr;
    }
    return null;
  }

  return agentAddr || termAddr || selectedAddr || null;
}

function splitMachineAddress(addr) {
  const raw = typeof addr === "string" ? addr.trim() : "";
  if (!raw) return { machine: null, local: "" };
  const idx = raw.indexOf("/");
  if (idx > 0) {
    return { machine: raw.slice(0, idx), local: raw.slice(idx + 1) };
  }
  return { machine: null, local: raw };
}

function qualifyTargetAddress(target) {
  const raw = typeof target === "string" ? target.trim() : "";
  if (!raw) return null;
  if (raw.includes("/")) return raw;
  const { machine } = activeSpaceContext();
  return machine ? `${machine}/${raw}` : raw;
}

function isTargetPresentInUi(addr) {
  if (!addr) return false;
  const aList = typeof agents === "function" ? agents() : null;
  if (Array.isArray(aList) && aList.some((a) => a?.address === addr)) return true;
  const tList = typeof terminals === "function" ? terminals() : null;
  if (Array.isArray(tList) && tList.some((t) => t?.address === addr)) return true;
  const pList = typeof panes === "function" ? panes() : null;
  if (Array.isArray(pList) && pList.some((p) => p?.terminal === addr)) return true;
  const trList = typeof shared === "function" ? shared("agents.trash") : null;
  if (Array.isArray(trList) && trList.some((it) => it?.address === addr)) return true;
  return false;
}

function formatShortTime(iso, epochMs = null) {
  return formatDateTime(iso, epochMs);
}

function formatDuration(ms) {
  if (typeof ms !== "number" || !Number.isFinite(ms)) return "";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const secs = Math.round(ms / 1000);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  return rem ? `${mins}m${rem}s` : `${mins}m`;
}

function parseJsonResult(res) {
  if (!res || res.code !== 0) {
    const raw = String(res?.stderr || res?.stdout || "").trim();
    try {
      const parsed = JSON.parse(raw);
      throw new Error(parsed?.error?.message || raw || `exit ${res?.code ?? "?"}`);
    } catch {
      throw new Error(raw || `exit ${res?.code ?? "?"}`);
    }
  }
  const text = String(res.stdout || "").trim();
  return text ? JSON.parse(text) : {};
}

function statusColor(status, t) {
  switch (status) {
    case "running":
      return t.warning ?? "#e5a93c";
    case "manual":
      return t.accent ?? "#5b8def";
    case "scheduled":
    case "completed":
      return t.success ?? "#4ec95f";
    case "failed":
    case "error":
    case "timeout":
      return t.danger ?? "#e5534b";
    case "missed":
    case "cancelled":
    case "paused":
    default:
      return t.dim ?? t.muted;
  }
}

function badgeLabel(status) {
  switch (status) {
    case "running": return tr("running", "运行中");
    case "manual": return tr("manual", "手动");
    case "scheduled": return tr("scheduled", "已计划");
    case "paused": return tr("paused", "已暂停");
    case "completed": return tr("completed", "已完成");
    case "failed": return tr("failed", "失败");
    case "error": return tr("error", "错误");
    case "timeout": return tr("timeout", "超时");
    case "cancelled": return tr("cancelled", "已取消");
    case "missed": return tr("missed", "已错过");
    default: return String(status || "-");
  }
}

function aiFallbackMessage(reason, summary = null) {
  switch (String(reason || "")) {
    case "ai_not_configured":
      return tr(
        "Core AI is not configured. Enable it in Settings → AI Assistant to use AI optimization.",
        "Core AI 尚未配置，请先在「设置 → AI 助手」中启用后再使用 AI 优化。",
      );
    case "ai_circuit_open":
      return tr(
        "Core AI is temporarily cooling down after recent failures. Please retry shortly.",
        "Core AI 因连续失败暂时熔断冷却中，请稍后重试。",
      );
    case "ai_unparseable_schedule":
      return summary
        ? tr(`Could not interpret schedule: ${summary}`, `无法解析该调度描述：${summary}`)
        : tr(
            "Could not interpret this schedule description. Try specifying a clearer time or cadence.",
            "无法解析该调度计划描述，请补充更明确的时间或周期（如「每天早上9点」「每30分钟」）。",
          );
    case "ai_timeout":
      return tr("AI optimization timed out. Please retry.", "AI 优化请求超时，请稍后重试。");
    case "ai_rate_limited":
      return tr("Core AI rate limit reached. Please retry shortly.", "Core AI 触发限流，请稍后重试。");
    default:
      return tr("AI optimization did not return a valid result. Please retry.", "AI 优化暂未返回有效结果，请稍后重试。");
  }
}

function toastInfo(title, body = "") {
  if (typeof notify === "function") {
    try {
      notify({ title, body, level: "info" });
    } catch {}
  }
}

export default class CronPanel extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.jobs = [];
    this.runs = [];
    this.trashedRuns = [];
    this.trashedCount = 0;
    this.runsViewMode = "active"; // "active" | "trash"
    this.confirmEmptyTrash = false;
    this.confirmPurgeRunId = null;
    this.status = null;
    this.selectedJobId = null;
    this.selectedRunId = null;
    this.outputContent = "";
    this.runOutputCollapsed = true;
    this.loading = false;
    this.loadingOutput = false;
    this.busyAction = null;
    this.error = null;
    this.showAll = true;
    this.formHeight = DEFAULT_FORM_HEIGHT;
    this.topHeight = DEFAULT_TOP_HEIGHT;
    this.refreshSeq = 0;
    this.runsSeq = 0;
    this.outputSeq = 0;

    // Create / Edit inline form state (created once in init(), never inside render()).
    this.formOpen = false;
    this.editingJobId = null;
    this.editingJob = null;
    this.editingInitialSchedule = "";
    this.scheduleForceDirty = false;
    this.formKind = "acp";
    this.formAgent = "claude";
    this.formModel = "";
    this.formEffort = "";
    this.modelPickerOpen = false;
    this.formSessionMode = "ephemeral"; // "ephemeral" | "keep" | "reuse"
    this.formContinuity = false;
    this.agentCatalog = (typeof shared === "function" ? shared(AGENT_CATALOG_KEY) : null) ?? {};

    // AI optimization states for schedule description and task prompt.
    this.optimizingSchedule = false;
    this.scheduleUndoText = null;
    this.scheduleAiResult = null;
    this.optimizingPrompt = false;
    this.promptUndoText = null;
    this.promptOptimizeSummary = null;
    this._applyingScheduleAi = false;
    this._applyingPromptAi = false;

    this.nameInput = InputState.new({ placeholder: tr("Task name (optional)", "任务名称（可选）") });
    this.scheduleInput = InputState.new({
      placeholder: tr(
        "Manual or natural language, e.g. manual, weekdays at 9am, every 30m...",
        "输入「手动执行」或自然语言，如 每天早上9点、每30分钟、10分钟后...",
      ),
    });
    this.agentInput = InputState.new({
      placeholder: tr("Preset or command (claude, codex, agy...)", "预设或命令（claude、codex、agy...）"),
    });
    this.customModelInput = InputState.new({
      placeholder: tr("Custom model ID…", "自定义模型 ID…"),
    });
    this.cwdInput = InputState.new({ placeholder: tr("Working directory", "工作目录") });
    this.promptInput = TextareaState.new({
      placeholder: tr("Task prompt sent to the agent...", "发送给 Agent 的任务指令..."),
    });
    this.promptInput.set_auto_grow?.(3, 7);
    this.lastConsumedDraftId = null;

    this.nameInput.on?.("change", (_e, c) => c?.notify?.());
    this.cwdInput.on?.("change", (_e, c) => c?.notify?.());
    this.customModelInput.on?.("change", (_e, c) => c?.notify?.());
    this.customModelInput.on?.("submit", (_e, c) => {
      const val = String(this.customModelInput?.value?.() ?? "").trim();
      if (val) {
        this.selectModel(val);
        this.modelPickerOpen = false;
        c?.notify?.();
      }
    });
    this.agentInput.on?.("change", (_e, c) => {
      const nextAgent = String(this.agentInput?.value?.() ?? "").trim();
      this.formAgent = nextAgent;
      const cat = this.currentCatalog();
      if (this.formEffort && !cat.efforts.includes(this.formEffort)) {
        this.formEffort = "";
      }
      c?.notify?.();
    });
    this.scheduleInput.on?.("change", (_e, c) => {
      if (!this._applyingScheduleAi) {
        this.scheduleForceDirty = false;
        const cur = String(this.scheduleInput?.value?.() ?? "").trim();
        if (this.scheduleAiResult && cur !== this.scheduleAiResult.appliedText) {
          this.scheduleAiResult = null;
        }
      }
      c?.notify?.();
    });
    this.promptInput.on?.("change", (_e, c) => {
      if (!this._applyingPromptAi) {
        this.promptOptimizeSummary = null;
      }
      c?.notify?.();
    });

    this.consumePendingDraft(cx);

    if (typeof checking !== "function" || !checking()) {
      this.refresh(cx, false);
      this.loadAgentCatalog(cx);
      cx?.timer?.every?.(POLL_INTERVAL_MS, (c) => {
        if (!this.formOpen) this.refresh(c, true);
      });
    }
  }

  currentAgentKey() {
    return String(this.agentInput?.value?.() ?? this.formAgent ?? "").trim();
  }

  currentCatalog() {
    return catalogForPreset(this.agentCatalog, this.currentAgentKey(), this.formModel);
  }

  selectAgentPreset(preset) {
    const prev = this.currentAgentKey();
    this.formAgent = preset;
    this.agentInput.set_value(preset);
    if (prev !== preset) {
      this.formModel = "";
      this.formEffort = "";
      this.modelPickerOpen = false;
      this.customModelInput?.set_value?.("");
    }
  }

  selectModel(nextModel) {
    this.formModel = String(nextModel ?? "").trim();
    const cat = this.currentCatalog();
    if (this.formEffort && !cat.efforts.includes(this.formEffort)) {
      this.formEffort = "";
    }
  }

  loadAgentCatalog(cx) {
    if (typeof checking === "function" && checking()) return;
    const work = async (acx) => {
      try {
        const { machine } = activeSpaceContext();
        const args = ["drove", "settings", "--json", ...(machine ? ["--on", machine] : [])];
        const res = await h2(args, { timeout: 5000 });
        if (res?.code === 0 && res.stdout) {
          const parsed = JSON.parse(res.stdout);
          const catalog = normalizeAgentCatalog(parsed?.agents?.agents);
          if (Object.keys(catalog).length > 0) {
            this.agentCatalog = catalog;
            if (typeof setShared === "function") setShared(AGENT_CATALOG_KEY, catalog);
            acx?.notify?.();
          }
        }
      } catch {}
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async runCron(args, timeout = 30000) {
    const { machine } = activeSpaceContext();
    const sep = args.indexOf("--");
    const head = sep >= 0 ? args.slice(0, sep) : args;
    const tail = sep >= 0 ? args.slice(sep) : [];
    const full = ["cron", ...head];
    if (machine) full.push("--on", machine);
    full.push("--json", ...tail);
    const res = await h2(full, { timeout });
    return parseJsonResult(res);
  }

  visibleRuns() {
    return this.runsViewMode === "trash" ? this.trashedRuns : this.runs;
  }

  collapseRunOutput(cx) {
    this.outputSeq += 1;
    this.selectedRunId = null;
    this.outputContent = "";
    this.loadingOutput = false;
    this.runOutputCollapsed = true;
    cx?.notify?.();
  }

  toggleRunOutput(runRecord, cx) {
    if (!runRecord?.run_id) return;
    const isCurrentlyExpanded =
      this.selectedRunId === runRecord.run_id &&
      (!this.runOutputCollapsed || Boolean(this.outputContent || this.loadingOutput));
    if (isCurrentlyExpanded) {
      this.collapseRunOutput(cx);
      return;
    }
    this.selectedRunId = runRecord.run_id;
    this.runOutputCollapsed = false;
    if (this.confirmPurgeRunId && this.confirmPurgeRunId !== runRecord.run_id) {
      this.confirmPurgeRunId = null;
    }
    if (runRecord.output_path) {
      this.loadOutput(runRecord.run_id, cx);
    } else {
      this.outputSeq += 1;
      const fallback = sanitizeCronOutputText(runRecord.error || runRecord.output_preview || "");
      this.outputContent = fallback;
      this.loadingOutput = false;
      cx?.notify?.();
    }
  }

  mdOptions(t) {
    const isDark = typeof settings === "function" ? (settings()?.dark ?? true) : true;
    return {
      dark: Boolean(isDark),
      foreground: t.foreground,
      muted: t.muted,
      link: t.accent ?? t.foreground,
      selection: t.selection ?? t.hover,
      code_background: t.code_bg ?? t.popover ?? t.background,
      inline_code_foreground: t.foreground,
      inline_code_background: t.background,
      border: t.border,
      heading: t.foreground,
    };
  }

  setRunsViewMode(mode, cx) {
    const next = mode === "trash" ? "trash" : "active";
    if (this.runsViewMode === next) return;
    this.runsViewMode = next;
    this.confirmEmptyTrash = false;
    this.confirmPurgeRunId = null;
    this.outputSeq += 1;
    this.selectedRunId = null;
    this.outputContent = "";
    this.loadingOutput = false;
    this.runOutputCollapsed = true;
    const list = this.visibleRuns();
    if (list.length > 0 && typeof checking === "function" && checking()) {
      this.selectedRunId = list[0].run_id;
    }
    cx?.notify?.();
    this.loadRuns(cx, false);
  }

  async fetchRunsData(silent = false) {
    const seq = ++this.runsSeq;
    const isTrash = this.runsViewMode === "trash";
    const args = ["runs", "--limit", "30"];
    if (isTrash) args.push("--trash");
    if (this.selectedJobId) args.push(this.selectedJobId);
    try {
      const res = await this.runCron(args);
      if (seq !== this.runsSeq) return;
      const list = Array.isArray(res?.runs) ? res.runs : [];
      if (isTrash) {
        this.trashedRuns = list;
        this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : list.length;
      } else {
        this.runs = list;
        if (typeof res?.trashed_count === "number") {
          this.trashedCount = res.trashed_count;
        }
      }
      if (this.runOutputCollapsed) {
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        return;
      }
      if (this.selectedRunId && !list.some((r) => r.run_id === this.selectedRunId)) {
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
        return;
      }
      if (this.selectedRunId) {
        const curRun = list.find((r) => r.run_id === this.selectedRunId);
        if (curRun?.output_path && (!silent || !this.outputContent)) {
          await this.fetchOutputData(this.selectedRunId);
        } else if (!curRun?.output_path) {
          this.outputContent = sanitizeCronOutputText(curRun?.error || curRun?.output_preview || "");
        }
      } else {
        this.outputContent = "";
      }
    } catch (err) {
      if (!silent) this.error = String(err?.message || err);
    }
  }

  async fetchOutputData(runId) {
    if (!runId) return;
    const seq = ++this.outputSeq;
    this.loadingOutput = true;
    try {
      const res = await this.runCron(["output", runId]);
      if (seq !== this.outputSeq) return;
      const raw = sanitizeCronOutputText(String(res?.content || ""));
      this.outputContent = raw.length > MAX_OUTPUT_CHARS ? `${raw.slice(0, MAX_OUTPUT_CHARS)}\n…` : raw;
    } catch {
      if (seq === this.outputSeq) this.outputContent = "";
    } finally {
      if (seq === this.outputSeq) this.loadingOutput = false;
    }
  }

  refresh(cx, silent = false) {
    if (typeof checking === "function" && checking()) return;
    const seq = ++this.refreshSeq;
    if (!silent) {
      this.loading = true;
      cx?.notify?.();
    }
    const work = async (acx) => {
      try {
        const listArgs = this.showAll ? ["ls", "--all"] : ["ls"];
        const [listRes, statusRes] = await Promise.all([
          this.runCron(listArgs),
          this.runCron(["status"]).catch(() => null),
        ]);
        if (seq !== this.refreshSeq) return;
        this.jobs = Array.isArray(listRes?.jobs) ? listRes.jobs : [];
        this.status = statusRes;
        this.error = null;
        if (this.selectedJobId && !this.jobs.some((j) => j.id === this.selectedJobId)) {
          this.selectedJobId = this.jobs[0]?.id ?? null;
        } else if (!this.selectedJobId && this.jobs.length > 0) {
          this.selectedJobId = this.jobs[0].id;
        }
        await this.fetchRunsData(true);
      } catch (err) {
        if (seq === this.refreshSeq) this.error = String(err?.message || err);
      } finally {
        if (seq === this.refreshSeq) this.loading = false;
        acx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  loadRuns(cx, silent = false) {
    if (typeof checking === "function" && checking()) return;
    const work = async (acx) => {
      await this.fetchRunsData(silent);
      acx?.notify?.();
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  loadOutput(runId, cx) {
    if (!runId || (typeof checking === "function" && checking())) return;
    this.loadingOutput = true;
    cx?.notify?.();
    const work = async (acx) => {
      await this.fetchOutputData(runId);
      acx?.notify?.();
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  resetFormAiState() {
    this.optimizingSchedule = false;
    this.scheduleUndoText = null;
    this.scheduleAiResult = null;
    this.optimizingPrompt = false;
    this.promptUndoText = null;
    this.promptOptimizeSummary = null;
  }

  consumePendingDraft(cx) {
    if (typeof shared !== "function") return false;
    const draft = shared(CRON_DRAFT_KEY);
    if (!draft || typeof draft !== "object") return false;
    const draftId = String(draft.id || draft.createdAt || "").trim() || JSON.stringify([draft.name || "", draft.prompt || "", draft.schedule || ""]);
    if (draftId && draftId === this.lastConsumedDraftId) return false;
    this.lastConsumedDraftId = draftId;
    if (typeof setShared === "function") {
      try {
        setShared(CRON_DRAFT_KEY, null);
      } catch {}
    }
    this.openCreateForm(cx, draft);
    return true;
  }

  openCreateForm(cx, draft = null) {
    const { folder, machine } = activeSpaceContext();
    const isDraft = Boolean(draft && typeof draft === "object");
    const draftKind = isDraft && draft.kind === "cli" ? "cli" : "acp";
    const draftAgent = isDraft && typeof draft.agent === "string" && draft.agent.trim()
      ? stripMachineAgentPreset(draft.agent, machine)
      : "claude";
    const draftModel = isDraft && typeof draft.model === "string" ? draft.model.trim() : "";
    const draftEffort = isDraft && typeof draft.effort === "string" ? draft.effort.trim().toLowerCase() : "";
    const draftName = isDraft && typeof draft.name === "string" ? draft.name.trim() : "";
    const draftPrompt = isDraft && typeof draft.prompt === "string" ? draft.prompt : "";
    const draftCwd = isDraft && typeof draft.cwd === "string" && draft.cwd.trim() ? draft.cwd.trim() : (folder || "");
    const defaultSchedule = isDraft
      ? (typeof draft.schedule === "string" && draft.schedule.trim()
          ? draft.schedule.trim()
          : (isZh() ? "手动执行" : "manual"))
      : (isZh() ? "每小时" : "every 1h");

    this.formOpen = true;
    this.editingJobId = null;
    this.editingJob = null;
    this.editingInitialSchedule = "";
    this.scheduleForceDirty = false;
    this.formKind = draftKind;
    this.formAgent = draftAgent;
    this.formModel = draftModel;
    this.formEffort = draftEffort;
    this.modelPickerOpen = false;
    this.formSessionMode = "ephemeral";
    this.formContinuity = false;
    this.resetFormAiState();
    this.nameInput.set_value(draftName);
    this.scheduleInput.set_value(defaultSchedule);
    this.agentInput.set_value(draftAgent);
    this.customModelInput.set_value("");
    this.cwdInput.set_value(draftCwd);
    this.promptInput.set_value(draftPrompt);
    this.error = null;
    this.loadAgentCatalog(cx);
    cx?.notify?.();
  }

  openEditForm(job, cx) {
    const { machine } = activeSpaceContext();
    const cleanAgent = job.agent ? stripMachineAgentPreset(job.agent, machine) : "";
    const agentDisplay = cleanAgent || (Array.isArray(job.argv) ? job.argv.join(" ") : "");
    this.formOpen = true;
    this.editingJobId = job.id;
    this.editingJob = job;
    this.scheduleForceDirty = false;
    this.formKind = job.kind || "acp";
    this.formAgent = cleanAgent;
    this.formModel = job.model || "";
    this.formEffort = String(job.effort || "").trim().toLowerCase();
    this.modelPickerOpen = false;
    this.formSessionMode = job.reuse_session ? "reuse" : job.keep_session ? "keep" : "ephemeral";
    this.formContinuity = Boolean(job.continuity);
    this.resetFormAiState();
    this.nameInput.set_value(job.name || "");
    const initialNl = extractInitialScheduleInput(job);
    this.editingInitialSchedule = initialNl;
    this.scheduleInput.set_value(initialNl);
    this.agentInput.set_value(agentDisplay);
    this.customModelInput.set_value("");
    this.cwdInput.set_value(job.cwd || "");
    this.promptInput.set_value(job.prompt || "");
    this.error = null;
    this.loadAgentCatalog(cx);
    cx?.notify?.();
  }

  applyScheduleText(nextText) {
    this._applyingScheduleAi = true;
    try {
      this.scheduleInput.set_value(nextText);
    } finally {
      this._applyingScheduleAi = false;
    }
  }

  applyPromptText(nextText) {
    this._applyingPromptAi = true;
    try {
      this.promptInput.set_value(nextText);
    } finally {
      this._applyingPromptAi = false;
    }
  }

  revertOptimizedSchedule(cx) {
    if (this.scheduleUndoText == null) return;
    const orig = this.scheduleUndoText;
    this.scheduleUndoText = null;
    this.scheduleAiResult = null;
    this.scheduleForceDirty = false;
    this.applyScheduleText(orig);
    cx?.notify?.();
  }

  revertOptimizedPrompt(cx) {
    if (this.promptUndoText == null) return;
    const orig = this.promptUndoText;
    this.promptUndoText = null;
    this.promptOptimizeSummary = null;
    this.applyPromptText(orig);
    cx?.notify?.();
  }

  startOptimizeSchedule(cx) {
    if (this.optimizingSchedule || this.busyAction) return;
    const work = async (acx) => {
      await this.optimizeSchedule(acx);
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async optimizeSchedule(cx) {
    const raw = String(this.scheduleInput.value?.() ?? "").trim();
    if (!raw || this.optimizingSchedule || this.busyAction) return;
    this.optimizingSchedule = true;
    this.error = null;
    cx?.notify?.();
    try {
      const parsed = await this.runCron(
        ["optimize-schedule", "--lang", isZh() ? "zh-CN" : "en", "--", raw],
        24000,
      );
      const optDesc = String(parsed?.optimizedDescription ?? "").trim();
      const canonical = String(parsed?.schedule ?? "").trim();
      if (parsed?.usedAi && (optDesc || canonical)) {
        const appliedText = optDesc || canonical;
        this.scheduleUndoText = raw;
        this.scheduleAiResult = {
          schedule: canonical || appliedText,
          description: optDesc || appliedText,
          parsed: parsed?.parsed ?? null,
          nextRunAt: parsed?.nextRunAt ? String(parsed.nextRunAt) : null,
          summary: parsed?.summary ? String(parsed.summary).trim() : null,
          appliedText,
        };
        this.applyScheduleText(appliedText);
      } else {
        this.error = aiFallbackMessage(parsed?.fallbackReason, parsed?.summary);
      }
    } catch (err) {
      this.error = tr(
        `AI schedule optimization failed: ${err?.message ?? err}`,
        `AI 调度计划优化失败：${err?.message ?? err}`,
      );
    } finally {
      this.optimizingSchedule = false;
      cx?.notify?.();
    }
  }

  startOptimizePrompt(cx) {
    if (this.optimizingPrompt || this.busyAction) return;
    const work = async (acx) => {
      await this.optimizePrompt(acx);
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async optimizePrompt(cx) {
    const raw = String(this.promptInput.value?.() ?? "").trim();
    if (!raw || this.optimizingPrompt || this.busyAction) return;
    this.optimizingPrompt = true;
    this.error = null;
    cx?.notify?.();
    try {
      const { machine } = activeSpaceContext();
      const ctx = buildCronPromptContext({
        kind: this.formKind,
        agent: this.currentAgentKey(),
        model: this.formModel,
        effort: this.formEffort,
        schedule: String(this.scheduleInput.value?.() ?? "").trim(),
        cwd: String(this.cwdInput.value?.() ?? "").trim(),
        name: String(this.nameInput.value?.() ?? "").trim(),
      });
      const args = [
        "ai",
        "polish-prompt",
        "--json",
        "--kind",
        this.formKind,
        "--lang",
        isZh() ? "zh-CN" : "en",
        "--context",
        ctx,
      ];
      if (machine) args.push("--on", machine);
      args.push("--", raw);
      const res = await h2(args, { timeout: 24000 });
      const parsed = parseJsonResult(res);
      const polished = String(parsed?.polished ?? "").trim();
      if (parsed?.usedAi && polished) {
        this.promptUndoText = raw;
        this.promptOptimizeSummary = parsed?.summary ? String(parsed.summary).trim() : null;
        this.applyPromptText(polished);
      } else {
        this.error = aiFallbackMessage(parsed?.fallbackReason);
      }
    } catch (err) {
      this.error = tr(
        `AI prompt optimization failed: ${err?.message ?? err}`,
        `AI 任务描述优化失败：${err?.message ?? err}`,
      );
    } finally {
      this.optimizingPrompt = false;
      cx?.notify?.();
    }
  }

  async performSubmit() {
    const { machine } = activeSpaceContext();
    const schedule = String(this.scheduleInput.value?.() ?? "").trim();
    const prompt = String(this.promptInput.value?.() ?? "").trim();
    const name = String(this.nameInput.value?.() ?? "").trim();
    const agent = stripMachineAgentPreset(this.currentAgentKey(), machine);
    const cwd = String(this.cwdInput.value?.() ?? "").trim();
    const model = String(this.formModel ?? "").trim();
    const effort = String(this.formEffort ?? "").trim();
    const hasExistingSchedule = Boolean(this.editingJobId && this.editingJob?.schedule);
    if (!schedule && !hasExistingSchedule) {
      this.error = tr("Schedule is required", "请填写调度计划");
      return false;
    }
    if (!agent) {
      this.error = tr("Agent preset is required", "请选择或填写 Agent 预设");
      return false;
    }
    this.busyAction = "save";
    this.error = null;
    try {
      if (this.editingJobId) {
        const args = [
          "edit",
          this.editingJobId,
          "--prompt", prompt,
          "--kind", this.formKind,
          "--agent", agent,
          "--model", model,
          "--effort", effort,
          "--keep-session", String(this.formSessionMode === "keep"),
          "--reuse-session", String(this.formSessionMode === "reuse"),
          "--continuity", String(this.formContinuity),
        ];
        const scheduleChanged = Boolean(schedule) && (
          !hasExistingSchedule ||
          this.scheduleForceDirty ||
          Boolean(this.scheduleAiResult) ||
          schedule !== this.editingInitialSchedule
        );
        if (scheduleChanged) {
          args.push("--schedule", schedule);
        }
        if (name) args.push("--name", name);
        if (cwd) args.push("--cwd", cwd);
        await this.runCron(args);
        toastInfo(tr("Task updated", "任务已更新"), name || this.editingJobId);
      } else {
        const args = ["create", schedule];
        if (prompt) args.push(prompt);
        args.push("--kind", this.formKind, "--agent", agent);
        if (name) args.push("--name", name);
        if (cwd) args.push("--cwd", cwd);
        if (model) args.push("--model", model);
        if (effort) args.push("--effort", effort);
        if (this.formSessionMode === "keep") args.push("--keep-session");
        if (this.formSessionMode === "reuse") args.push("--reuse-session");
        if (this.formContinuity) args.push("--continuity");
        const created = await this.runCron(args);
        if (created?.id) this.selectedJobId = created.id;
        const createdCode = formatTaskCode(created);
        toastInfo(
          tr("Task created", "已创建任务"),
          [createdCode, created?.name || name || schedule].filter(Boolean).join(" "),
        );
      }
      this.formOpen = false;
      this.editingJobId = null;
      this.editingJob = null;
      this.scheduleForceDirty = false;
      this.modelPickerOpen = false;
      this.resetFormAiState();
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      return false;
    } finally {
      this.busyAction = null;
    }
  }

  submitForm(cx) {
    if (this.busyAction) return;
    const work = async (acx) => {
      acx?.notify?.();
      const ok = await this.performSubmit();
      acx?.notify?.();
      if (ok && (typeof checking !== "function" || !checking())) {
        this.refresh(acx, false);
      }
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  actOnJob(action, job, cx) {
    if (this.busyAction) return;
    this.busyAction = `${action}:${job.id}`;
    this.error = null;
    cx?.notify?.();
    const taskCode = formatTaskCode(job);
    const label = [taskCode, job.name].filter(Boolean).join(" ") || job.id;
    const work = async (acx) => {
      try {
        if (action === "run") {
          await this.runCron(["run", job.id]);
          toastInfo(tr(`Triggered ${label}`, `已触发 ${label}`));
        } else if (action === "run-current") {
          const curTarget = activeFocusedAgent();
          if (!curTarget) {
            throw new Error(tr("No active Agent focused", "当前未聚焦可用 Agent"));
          }
          const { machine: spaceMachine } = activeSpaceContext();
          const parsedTarget = splitMachineAddress(curTarget);
          if ((parsedTarget.machine || null) !== (spaceMachine || null)) {
            throw new Error(
              tr(
                `Selected Agent (${curTarget}) belongs to another machine`,
                `当前选中的 Agent (${curTarget}) 属于其他主机，无法直接执行当前主机上的任务`,
              ),
            );
          }
          await this.runCron(["run", job.id, "--mode", "current", "--target", parsedTarget.local]);
          toastInfo(
            tr(`Running ${label} in ${curTarget}`, `已在当前 Agent (${curTarget}) 中执行 ${label}`),
          );
        } else if (action === "run-new") {
          await this.runCron(["run", job.id, "--mode", "new"]);
          toastInfo(tr(`Started ${label} in new Agent`, `已新开 Agent 执行 ${label}`));
        } else if (action === "pause") {
          await this.runCron(["pause", job.id]);
        } else if (action === "resume") {
          await this.runCron(["resume", job.id]);
        } else if (action === "cancel") {
          await this.runCron(["cancel", job.id]);
        } else if (action === "rm") {
          await this.runCron(["rm", job.id]);
          if (this.selectedJobId === job.id) {
            this.selectedJobId = null;
            this.selectedRunId = null;
            this.outputContent = "";
          }
        }
        this.busyAction = null;
        this.refresh(acx, false);
      } catch (err) {
        this.error = String(err?.message || err);
        this.busyAction = null;
        acx?.notify?.();
      }
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  closeAssociatedAgents(rawTargets) {
    if (!Array.isArray(rawTargets) || rawTargets.length === 0) return [];
    const activeTargets = new Set(
      this.runs
        .filter((r) => r?.status === "running" && typeof r?.target === "string" && r.target.trim())
        .map((r) => qualifyTargetAddress(r.target)),
    );
    const seen = new Set();
    const closed = [];
    for (const raw of rawTargets) {
      const qualified = qualifyTargetAddress(raw);
      if (!qualified || seen.has(qualified) || activeTargets.has(qualified)) continue;
      seen.add(qualified);
      if (isTargetPresentInUi(qualified) && typeof run === "function") {
        try {
          run("agent.purge", { terminal: qualified, confirmed: true });
          closed.push(qualified);
        } catch {}
      }
    }
    return closed;
  }

  async performTrashRun(runRecord, cx) {
    if (!runRecord?.run_id || runRecord.status === "running" || this.busyAction) return false;
    this.busyAction = `run-trash:${runRecord.run_id}`;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-trash", runRecord.run_id]);
      this.runs = this.runs.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : this.trashedCount + 1;
      if (this.selectedRunId === runRecord.run_id) {
        this.outputSeq += 1;
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
      }
      const targets = [
        ...(runRecord.target ? [runRecord.target] : []),
        ...(Array.isArray(res?.closed_targets) ? res.closed_targets : []),
      ];
      this.closeAssociatedAgents(targets);
      toastInfo(tr("Moved run to recycle bin", "已移入执行历史回收站"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  trashRun(runRecord, cx) {
    if (!runRecord?.run_id || runRecord.status === "running" || this.busyAction) return;
    const work = (acx) => this.performTrashRun(runRecord, acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async performClearJobRuns(cx) {
    if (this.busyAction) return false;
    const args = this.selectedJobId ? ["run-trash", "--job", this.selectedJobId] : ["run-trash", "--all"];
    const clearingTargets = this.runs
      .filter((r) => r.status !== "running" && (!this.selectedJobId || r.job_id === this.selectedJobId))
      .map((r) => r.target)
      .filter(Boolean);
    this.busyAction = "run-trash:batch";
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args);
      const count = Number(res?.count ?? 0);
      this.runs = this.runs.filter((r) => r.status === "running");
      if (typeof res?.trashed_count === "number") {
        this.trashedCount = res.trashed_count;
      } else {
        this.trashedCount += count;
      }
      if (this.selectedRunId && !this.runs.some((r) => r.run_id === this.selectedRunId)) {
        this.outputSeq += 1;
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
      }
      this.closeAssociatedAgents([
        ...clearingTargets,
        ...(Array.isArray(res?.closed_targets) ? res.closed_targets : []),
      ]);
      if (count > 0) {
        toastInfo(
          tr(`Moved ${count} run(s) to recycle bin`, `已将 ${count} 条执行历史移入回收站`),
          tr("Open the recycle bin to inspect or restore.", "可在回收站中查看、恢复或彻底删除。"),
        );
      }
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  clearJobRuns(cx) {
    if (this.busyAction) return;
    const work = (acx) => this.performClearJobRuns(acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async performRestoreRun(runRecord, cx) {
    if (!runRecord?.run_id || this.busyAction) return false;
    this.busyAction = `run-restore:${runRecord.run_id}`;
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-restore", runRecord.run_id]);
      this.trashedRuns = this.trashedRuns.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : Math.max(0, this.trashedCount - 1);
      if (this.selectedRunId === runRecord.run_id) {
        this.outputSeq += 1;
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
      }
      toastInfo(tr("Run restored", "已恢复执行记录"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  restoreRun(runRecord, cx) {
    if (!runRecord?.run_id || this.busyAction) return;
    const work = (acx) => this.performRestoreRun(runRecord, acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async performRestoreAllTrashedRuns(cx) {
    if (this.busyAction) return false;
    const args = this.selectedJobId ? ["run-restore", "--job", this.selectedJobId] : ["run-restore", "--all"];
    this.busyAction = "run-restore:batch";
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args);
      const count = Number(res?.count ?? 0);
      this.trashedRuns = [];
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : 0;
      this.selectedRunId = null;
      this.outputContent = "";
      if (this.trashedCount === 0) {
        this.runsViewMode = "active";
      }
      if (count > 0) {
        toastInfo(tr(`Restored ${count} run(s)`, `已恢复 ${count} 条执行记录`));
      }
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  restoreAllTrashedRuns(cx) {
    if (this.busyAction) return;
    const work = (acx) => this.performRestoreAllTrashedRuns(acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async performPurgeRun(runRecord, cx) {
    if (!runRecord?.run_id || this.busyAction) return false;
    this.busyAction = `run-purge:${runRecord.run_id}`;
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-purge", runRecord.run_id]);
      this.trashedRuns = this.trashedRuns.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : Math.max(0, this.trashedCount - 1);
      if (this.selectedRunId === runRecord.run_id) {
        this.outputSeq += 1;
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
      }
      this.closeAssociatedAgents([
        ...(runRecord.target ? [runRecord.target] : []),
        ...(Array.isArray(res?.closed_targets) ? res.closed_targets : []),
      ]);
      toastInfo(tr("Permanently deleted run & output", "已彻底删除执行记录与输出"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  purgeRun(runRecord, cx) {
    if (!runRecord?.run_id || this.busyAction) return;
    const work = (acx) => this.performPurgeRun(runRecord, acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async performEmptyRunsTrash(cx) {
    if (this.busyAction) return false;
    const args = this.selectedJobId ? ["runs-empty-trash", "--job", this.selectedJobId] : ["runs-empty-trash"];
    const emptyingTargets = this.trashedRuns
      .filter((r) => !this.selectedJobId || r.job_id === this.selectedJobId)
      .map((r) => r.target)
      .filter(Boolean);
    this.busyAction = "runs-empty-trash";
    this.confirmEmptyTrash = false;
    this.confirmPurgeRunId = null;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args);
      const count = Number(res?.count ?? 0);
      this.trashedRuns = [];
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : 0;
      this.selectedRunId = null;
      this.outputContent = "";
      this.closeAssociatedAgents([
        ...emptyingTargets,
        ...(Array.isArray(res?.closed_targets) ? res.closed_targets : []),
      ]);
      toastInfo(
        tr("Recycle bin emptied", "已清空执行历史回收站"),
        count > 0 ? tr(`Permanently deleted ${count} run(s)`, `已彻底删除 ${count} 条执行记录与归档输出`) : "",
      );
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) {
        this.refresh(cx, true);
      } else {
        cx?.notify?.();
      }
      return true;
    } catch (err) {
      this.error = String(err?.message || err);
      this.busyAction = null;
      cx?.notify?.();
      return false;
    }
  }

  emptyRunsTrash(cx) {
    if (this.busyAction) return;
    const work = (acx) => this.performEmptyRunsTrash(acx);
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  renderAiOptimizeButton(id, busy, enabled, tooltip, onClick, t) {
    const active = enabled || busy;
    return h_flex()
      .id(id)
      .h(22)
      .px(7)
      .gap(4)
      .flex_none()
      .items_center()
      .rounded(5)
      .border_1()
      .border_color(active ? (withAlpha(PURPLE, "66") ?? PURPLE) : t.border)
      .bg(active ? (withAlpha(PURPLE, "18") ?? t.background) : t.background)
      .text_size(10.5)
      .font_medium()
      .text_color(active ? PURPLE : (t.dim ?? t.muted))
      .when(enabled, (b) => b.cursor_pointer().hover((s) => s.bg(withAlpha(PURPLE, "2c") ?? t.hover)))
      .tooltip(tooltip)
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .when(enabled, (b) => b.on_click(onClick))
      .child(
        busy
          ? svg("mods/workspace-chrome/spinner.svg").size(11).spin(900).text_color(PURPLE)
          : svg("mods/peek/sparkles.svg").size(11).text_color(enabled ? PURPLE : (t.dim ?? t.muted)),
      )
      .child(busy ? tr("Optimizing…", "优化中…") : tr("AI Optimize", "AI 优化"));
  }

  renderForm(t) {
    const accent = t.accent ?? "#5b8def";
    const zh = isZh();
    const chip = (id, label, active, onClick) =>
      div()
        .id(id)
        .px(7)
        .py(2)
        .rounded(5)
        .text_size(11)
        .cursor_pointer()
        .border_1()
        .border_color(active ? accent : t.border)
        .bg(active ? (withAlpha(accent, "1c") ?? t.selection ?? t.hover) : t.background)
        .text_color(active ? t.foreground : t.muted)
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click(onClick)
        .child(label);

    const fieldLabel = (text) => div().text_size(11).text_color(t.muted).child(text);
    const inputBox = (id, state) =>
      div()
        .id(id)
        .h(28)
        .w_full()
        .px(8)
        .py(4)
        .rounded(6)
        .bg(t.background)
        .border_1()
        .border_color(t.border)
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .child(Input.new(state).size_full().text_size(12).text_color(t.foreground));

    const curAgent = this.currentAgentKey();
    const curSchedule = String(this.scheduleInput.value?.() ?? "").trim();
    const curPrompt = String(this.promptInput.value?.() ?? "").trim();
    const cat = this.currentCatalog();
    const effLabels = effortLabels(zh);
    const modelDisplay = this.formModel
      ? this.formModel
      : cat.defaultModel
        ? `${tr("Default", "默认")} (${cat.defaultModel})`
        : tr("Default", "默认");
    const parsedRule = resolveFormScheduleRule({
      input: curSchedule,
      aiResult: this.scheduleAiResult,
      editingJob: this.editingJob,
      initialInput: this.editingInitialSchedule,
      forceDirty: this.scheduleForceDirty,
      isZh: zh,
      nowMs: Date.now(),
    });
    const ruleAccent =
      parsedRule.tone === "success"
        ? (t.success ?? "#4ec95f")
        : parsedRule.tone === "purple"
          ? PURPLE
          : parsedRule.tone === "warning"
            ? (t.warning ?? "#e5a93c")
            : parsedRule.tone === "normal"
              ? accent
              : (t.dim ?? t.muted);
    const ruleBorderColor =
      parsedRule.tone === "muted"
        ? t.border
        : (withAlpha(ruleAccent, "44") ?? t.border);
    const ruleSubColor =
      parsedRule.tone === "warning"
        ? (t.warning ?? "#e5a93c")
        : parsedRule.tone === "purple"
          ? PURPLE
          : parsedRule.tone === "success"
            ? (t.success ?? "#4ec95f")
            : t.muted;
    const canOptimizeSchedule = Boolean(curSchedule) && !isManualScheduleInput(curSchedule) && !this.optimizingSchedule && !this.busyAction;
    const canOptimizePrompt = Boolean(curPrompt) && !this.optimizingPrompt && !this.busyAction;
    const editingCode = this.editingJob ? formatTaskCode(this.editingJob) : "";

    const formContent = v_flex()
      .w_full()
      .p(10)
      .gap(8)
      .child(
        h_flex()
          .items_center()
          .justify_between()
          .child(
            div()
              .font_semibold()
              .text_size(12)
              .text_color(t.foreground)
              .child(
                this.editingJobId
                  ? editingCode
                    ? tr(`Edit Task ${editingCode}`, `编辑任务 ${editingCode}`)
                    : tr("Edit Task", "编辑任务")
                  : tr("New Task", "新建任务"),
              ),
          )
          .child(
            div()
              .id("cron-form-close")
              .px(6)
              .py(2)
              .rounded(4)
              .text_size(11)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) => {
                this.formOpen = false;
                this.editingJobId = null;
                this.editingJob = null;
                this.scheduleForceDirty = false;
                this.modelPickerOpen = false;
                cx.notify();
              })
              .child(tr("Close", "关闭")),
          ),
      )
      .child(
        h_flex()
          .gap(6)
          .items_center()
          .child(fieldLabel(tr("Plane:", "类型:")))
          .child(chip("cron-kind-acp", tr("ACP Agent (Headless)", "ACP 无头智能体"), this.formKind === "acp", (_e, cx) => {
            this.formKind = "acp";
            cx.notify();
          }))
          .child(chip("cron-kind-cli", tr("CLI Agent (PTY)", "CLI 终端智能体"), this.formKind === "cli", (_e, cx) => {
            this.formKind = "cli";
            cx.notify();
          })),
      )
      .child(
        v_flex()
          .gap(4)
          .child(fieldLabel(tr("Agent Preset", "Agent 预设")))
          .child(
            h_flex()
              .gap(4)
              .flex_wrap()
              .children(
                CRON_AGENT_PRESETS.map((preset) =>
                  chip(`cron-agent-${preset}`, preset, curAgent === preset, (_e, cx) => {
                    this.selectAgentPreset(preset);
                    cx.notify();
                  }),
                ),
              ),
          )
          .child(inputBox("cron-input-agent", this.agentInput)),
      )
      // Model & Reasoning Effort configuration
      .child(
        v_flex()
          .gap(5)
          .child(
            h_flex()
              .gap(8)
              .items_start()
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(3)
                  .child(fieldLabel(tr("Model", "模型")))
                  .child(
                    h_flex()
                      .id("cron-model-toggle")
                      .w_full()
                      .min_w(0)
                      .h(28)
                      .px(8)
                      .gap(6)
                      .items_center()
                      .justify_between()
                      .rounded(6)
                      .border_1()
                      .border_color(this.modelPickerOpen || this.formModel ? accent : t.border)
                      .bg(this.formModel ? (withAlpha(accent, "18") ?? t.background) : t.background)
                      .text_size(11.5)
                      .text_color(this.formModel ? t.foreground : t.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(t.foreground))
                      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        this.modelPickerOpen = !this.modelPickerOpen;
                        cx.notify();
                      })
                      .child(div().flex_1().min_w(0).truncate().child(modelDisplay))
                      .child(
                        svg(
                          this.modelPickerOpen
                            ? "mods/workspace-chrome/chevron-down.svg"
                            : "mods/workspace-chrome/chevron-right.svg",
                        )
                          .size(11)
                          .flex_none()
                          .text_color(t.dim ?? t.muted),
                      ),
                  ),
              )
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(3)
                  .child(fieldLabel(tr("Reasoning Effort", "思考强度")))
                  .child(
                    h_flex()
                      .id("cron-effort-row")
                      .w_full()
                      .min_w(0)
                      .gap(4)
                      .flex_wrap()
                      .child(
                        chip("cron-eff-default", effLabels[""], !this.formEffort, (_e, cx) => {
                          this.formEffort = "";
                          cx.notify();
                        }),
                      )
                      .children(
                        cat.efforts.map((eff) =>
                          chip(
                            `cron-eff-${eff}`,
                            effLabels[eff] ?? eff,
                            this.formEffort === eff,
                            (_e, cx) => {
                              this.formEffort = eff;
                              cx.notify();
                            },
                          ),
                        ),
                      ),
                  ),
              ),
          )
          .when(this.modelPickerOpen, (dropEl) => {
            const rowCount = 1 + cat.models.length;
            const listH = Math.min(Math.max(rowCount * 26 + 4, 30), 156);
            return dropEl.child(
              v_flex()
                .id("cron-model-dropdown")
                .w_full()
                .min_w(0)
                .p(6)
                .gap(4)
                .rounded(7)
                .bg(t.background)
                .border_1()
                .border_color(t.border)
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_scroll_wheel((_e, cx) => cx.stop_propagation())
                .child(
                  div()
                    .id("cron-model-list")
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
                            .id("cron-model-opt-default")
                            .h(24)
                            .px(7)
                            .gap(6)
                            .items_center()
                            .rounded(5)
                            .cursor_pointer()
                            .when(!this.formModel, (x) => x.bg(t.selection ?? t.hover))
                            .hover((s) => s.bg(t.hover))
                            .on_click((_e, cx) => {
                              this.selectModel("");
                              this.modelPickerOpen = false;
                              cx.notify();
                            })
                            .child(
                              div()
                                .flex_1()
                                .min_w(0)
                                .truncate()
                                .text_size(11.5)
                                .text_color(!this.formModel ? t.foreground : t.muted)
                                .child(
                                  cat.defaultModel
                                    ? `${tr("Default", "默认")} (${cat.defaultModel})`
                                    : tr("Default (agent config)", "默认（沿用 Agent 配置）"),
                                ),
                            )
                            .when(!this.formModel, (ck) =>
                              ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent)),
                            ),
                        )
                        .children(
                          cat.models.map((m, idx) => {
                            const picked = this.formModel === m;
                            return h_flex()
                              .id(`cron-model-opt-${idx}`)
                              .h(24)
                              .px(7)
                              .gap(6)
                              .items_center()
                              .rounded(5)
                              .cursor_pointer()
                              .when(picked, (x) => x.bg(t.selection ?? t.hover))
                              .hover((s) => s.bg(t.hover))
                              .on_click((_e, cx) => {
                                this.selectModel(m);
                                this.modelPickerOpen = false;
                                cx.notify();
                              })
                              .child(
                                div()
                                  .flex_1()
                                  .min_w(0)
                                  .truncate()
                                  .text_size(11.5)
                                  .text_color(picked ? t.foreground : t.muted)
                                  .child(m),
                              )
                              .when(picked, (ck) =>
                                ck.child(svg("mods/workspace-chrome/check.svg").size(11).flex_none().text_color(accent)),
                              );
                          }),
                        ),
                    ),
                )
                .child(
                  h_flex()
                    .w_full()
                    .pt(4)
                    .gap(5)
                    .items_center()
                    .border_t(1)
                    .border_color(t.border)
                    .child(
                      div()
                        .id("cron-model-custom-input")
                        .flex_1()
                        .min_w(0)
                        .h(24)
                        .px(7)
                        .py(3)
                        .rounded(5)
                        .border_1()
                        .border_color(t.border)
                        .bg(t.raised)
                        .child(Input.new(this.customModelInput).size_full().text_size(11).text_color(t.foreground)),
                    )
                    .child(
                      div()
                        .id("cron-model-custom-ok")
                        .h(24)
                        .px(8)
                        .flex_none()
                        .flex()
                        .items_center()
                        .rounded(5)
                        .bg(t.raised)
                        .border_1()
                        .border_color(t.border)
                        .text_size(10.5)
                        .text_color(t.foreground)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover))
                        .on_click((_e, cx) => {
                          const val = String(this.customModelInput?.value?.() ?? "").trim();
                          if (val) {
                            this.selectModel(val);
                            this.modelPickerOpen = false;
                            cx.notify();
                          }
                        })
                        .child(tr("Use", "使用")),
                    ),
                ),
            );
          }),
      )
      // Schedule plan (two columns: Parsed Rule display + Natural Language input + presets + AI optimize)
      .child(
        v_flex()
          .gap(5)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(6)
              .child(fieldLabel(tr("Schedule Rule", "调度规则")))
              .child(
                this.renderAiOptimizeButton(
                  "cron-schedule-optimize",
                  this.optimizingSchedule,
                  canOptimizeSchedule,
                  tr(
                    "Optimize & parse natural-language schedule with Core AI (one-click undo)",
                    "使用 Core AI 优化并解析自然语言调度计划（支持一键撤销）",
                  ),
                  (_e, cx) => this.startOptimizeSchedule(cx),
                  t,
                ),
              ),
          )
          .child(
            h_flex()
              .gap(4)
              .flex_wrap()
              .children(
                SCHEDULE_PRESETS.map((p, idx) => {
                  const presetVal = zh ? p.valueZh : p.valueEn;
                  return chip(
                    `cron-sched-${idx}`,
                    zh ? p.zh : p.label,
                    curSchedule === presetVal,
                    (_e, cx) => {
                      this.scheduleUndoText = null;
                      this.scheduleAiResult = null;
                      this.scheduleForceDirty = true;
                      this.applyScheduleText(presetVal);
                      cx.notify();
                    },
                  );
                }),
              ),
          )
          .child(
            h_flex()
              .id("cron-schedule-columns")
              .w_full()
              .gap(8)
              .items_start()
              // Column 1: Parsed rule display
              .child(
                v_flex()
                  .id("cron-schedule-rule-col")
                  .flex_1()
                  .min_w(0)
                  .gap(3)
                  .child(fieldLabel(tr("Parsed Rule", "解析后的规则")))
                  .child(
                    v_flex()
                      .id("cron-schedule-rule-box")
                      .w_full()
                      .min_h(28)
                      .px(8)
                      .py(5)
                      .gap(3)
                      .rounded(6)
                      .bg(t.background)
                      .border_1()
                      .border_color(ruleBorderColor)
                      .child(
                        h_flex()
                          .items_center()
                          .gap(6)
                          .min_w(0)
                          .flex_wrap()
                          .child(
                            div()
                              .id("cron-schedule-rule-kind")
                              .flex_none()
                              .px(5)
                              .py(1)
                              .rounded(4)
                              .bg(withAlpha(ruleAccent, "1c") ?? t.raised)
                              .text_size(10)
                              .font_medium()
                              .text_color(ruleAccent)
                              .child(parsedRule.kindTag),
                          )
                          .child(
                            div()
                              .id("cron-schedule-rule-value")
                              .flex_1()
                              .min_w(0)
                              .text_size(11.5)
                              .font_medium()
                              .text_color(parsedRule.status === "empty" ? t.muted : t.foreground)
                              .whitespace_normal()
                              .child(parsedRule.primary),
                          )
                          .when(Boolean(parsedRule.expr), (exprEl) =>
                            exprEl.child(
                              div()
                                .id("cron-schedule-rule-expr")
                                .flex_none()
                                .px(5)
                                .py(1)
                                .rounded(4)
                                .bg(t.raised)
                                .border_1()
                                .border_color(t.border)
                                .text_size(10)
                                .text_color(t.dim ?? t.muted)
                                .child(parsedRule.expr),
                            ),
                          )
                          .when(Boolean(parsedRule.meta), (metaEl) =>
                            metaEl.child(
                              div()
                                .flex_none()
                                .text_size(10)
                                .text_color(t.dim ?? t.muted)
                                .child(parsedRule.meta),
                            ),
                          ),
                      )
                      .when(Boolean(parsedRule.subline), (pvEl) =>
                        pvEl.child(
                          div()
                            .id("cron-schedule-preview")
                            .text_size(10.5)
                            .text_color(ruleSubColor)
                            .whitespace_normal()
                            .child(parsedRule.subline),
                        ),
                      ),
                  ),
              )
              // Column 2: Natural language input
              .child(
                v_flex()
                  .id("cron-schedule-input-col")
                  .flex_1()
                  .min_w(0)
                  .gap(3)
                  .child(fieldLabel(tr("Natural Language Description", "自然语言描述")))
                  .child(inputBox("cron-input-schedule", this.scheduleInput))
                  .child(
                    div()
                      .id("cron-schedule-input-hint")
                      .text_size(10)
                      .text_color(t.dim ?? t.muted)
                      .whitespace_normal()
                      .child(
                        this.editingJobId
                          ? tr(
                              "Leave empty to keep current rule, or type natural language to update.",
                              "留空保持当前规则，输入自然语言可实时解析并更新。",
                            )
                          : tr(
                              "Enter natural language (EN/ZH) or 5-field cron.",
                              "输入中英文自然语言描述，或标准 5 段 Cron 表达式。",
                            ),
                      ),
                  ),
              ),
          )
          .when(Boolean(this.scheduleAiResult), (el) => {
            const aiRes = this.scheduleAiResult;
            return el.child(
              h_flex()
                .id("cron-schedule-ai-bar")
                .w_full()
                .px(8)
                .py(5)
                .gap(6)
                .items_center()
                .rounded(6)
                .bg(withAlpha(PURPLE, "14") ?? t.background)
                .border_1()
                .border_color(withAlpha(PURPLE, "44") ?? t.border)
                .child(svg("mods/peek/sparkles.svg").size(11).flex_none().text_color(PURPLE))
                .child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .text_size(10.5)
                    .text_color(t.foreground)
                    .whitespace_normal()
                    .child(
                      [
                        aiRes.summary || tr("Schedule optimized", "调度计划已优化"),
                        `${tr("Expr", "表达式")}: ${aiRes.schedule}`,
                        aiRes.nextRunAt ? `${tr("Next", "下次")}: ${formatShortTime(aiRes.nextRunAt)}` : null,
                      ]
                        .filter(Boolean)
                        .join(" · "),
                    ),
                )
                .when(Boolean(aiRes.schedule && curSchedule !== aiRes.schedule), (btnEl) =>
                  btnEl.child(
                    div()
                      .id("cron-schedule-use-expr")
                      .flex_none()
                      .px(6)
                      .py(2)
                      .rounded(4)
                      .bg(t.background)
                      .border_1()
                      .border_color(t.border)
                      .text_size(10)
                      .text_color(t.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(t.foreground))
                      .on_click((_e, cx) => {
                        this.applyScheduleText(aiRes.schedule);
                        if (this.scheduleAiResult) {
                          this.scheduleAiResult = { ...this.scheduleAiResult, appliedText: aiRes.schedule };
                        }
                        cx.notify();
                      })
                      .child(tr("Use Expr", "用表达式")),
                  ),
                )
                .when(this.scheduleUndoText != null, (undoEl) =>
                  undoEl.child(
                    div()
                      .id("cron-schedule-undo")
                      .flex_none()
                      .px(6)
                      .py(2)
                      .rounded(4)
                      .bg(t.background)
                      .border_1()
                      .border_color(t.border)
                      .text_size(10)
                      .text_color(t.foreground)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover))
                      .on_click((_e, cx) => this.revertOptimizedSchedule(cx))
                      .child(tr("Undo", "撤销")),
                  ),
                )
                .child(
                  div()
                    .id("cron-schedule-ai-dismiss")
                    .flex_none()
                    .px(4)
                    .text_size(11)
                    .text_color(t.dim ?? t.muted)
                    .cursor_pointer()
                    .hover((s) => s.text_color(t.foreground))
                    .on_click((_e, cx) => {
                      this.scheduleUndoText = null;
                      this.scheduleAiResult = null;
                      cx.notify();
                    })
                    .child("×"),
                ),
            );
          })
          .child(
            v_flex()
              .id("cron-schedule-guide")
              .w_full()
              .px(8)
              .py(5)
              .gap(2)
              .rounded(6)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .child(
                div()
                  .text_size(10.5)
                  .text_color(t.muted)
                  .whitespace_normal()
                  .child(
                    tr(
                      "Tip: Choose \"Manual\" for manual-only execution, describe schedules in natural language (e.g. \"every day at 9am\", \"weekdays 9am-6pm every 2h\", \"tomorrow at 10am\", \"in 30m\"), or enter 5-field cron (\"0 9 * * 1-5\").",
                      "提示：选择「手动执行」不设时间、仅手动触发；也可用自然语言描述定时规则（如「每天早上9点」「工作日 9:00-18:00 每2小时」「每周一、三、五 14:30」「10分钟后」「明天上午10点」）或标准 Cron（0 9 * * 1-5）。",
                    ),
                  ),
              ),
          ),
      )
      .child(
        h_flex()
          .gap(6)
          .child(
            v_flex()
              .flex_1()
              .min_w(0)
              .gap(3)
              .child(fieldLabel(tr("Name", "名称")))
              .child(inputBox("cron-input-name", this.nameInput)),
          )
          .child(
            v_flex()
              .flex_1()
              .min_w(0)
              .gap(3)
              .child(fieldLabel(tr("Working Directory", "工作目录")))
              .child(inputBox("cron-input-cwd", this.cwdInput)),
          ),
      )
      // Task description / prompt with AI optimize
      .child(
        v_flex()
          .id("cron-prompt-section")
          .my(6)
          .gap(6)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(6)
              .child(fieldLabel(tr("Task Prompt", "任务描述 / 指令")))
              .child(
                this.renderAiOptimizeButton(
                  "cron-prompt-optimize",
                  this.optimizingPrompt,
                  canOptimizePrompt,
                  tr(
                    "Optimize task prompt with Core AI for clarity and structure (one-click undo)",
                    "使用 Core AI 优化任务描述，让执行目标与约束更清晰（支持一键撤销）",
                  ),
                  (_e, cx) => this.startOptimizePrompt(cx),
                  t,
                ),
              ),
          )
          .child(
            div()
              .id("cron-input-prompt")
              .min_h(88)
              .w_full()
              .px(10)
              .py(10)
              .rounded(6)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .cursor_text()
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click(() => this.promptInput?.focus?.())
              .child(
                Textarea.new(this.promptInput)
                  .w_full()
                  .min_h(66)
                  .text_size(12)
                  .line_height("19px")
                  .text_color(t.foreground),
              ),
          )
          .when(this.promptUndoText != null, (el) =>
            el.child(
              h_flex()
                .id("cron-prompt-ai-bar")
                .w_full()
                .px(8)
                .py(5)
                .gap(6)
                .items_center()
                .rounded(6)
                .bg(withAlpha(PURPLE, "14") ?? t.background)
                .border_1()
                .border_color(withAlpha(PURPLE, "44") ?? t.border)
                .child(svg("mods/peek/sparkles.svg").size(11).flex_none().text_color(PURPLE))
                .child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .truncate()
                    .text_size(10.5)
                    .text_color(t.foreground)
                    .child(this.promptOptimizeSummary || tr("Task prompt optimized by AI", "任务描述已由 AI 优化")),
                )
                .child(
                  div()
                    .id("cron-prompt-undo")
                    .flex_none()
                    .px(6)
                    .py(2)
                    .rounded(4)
                    .bg(t.background)
                    .border_1()
                    .border_color(t.border)
                    .text_size(10)
                    .text_color(t.foreground)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover))
                    .on_click((_e, cx) => this.revertOptimizedPrompt(cx))
                    .child(tr("Undo", "撤销")),
                )
                .child(
                  div()
                    .id("cron-prompt-ai-dismiss")
                    .flex_none()
                    .px(4)
                    .text_size(11)
                    .text_color(t.dim ?? t.muted)
                    .cursor_pointer()
                    .hover((s) => s.text_color(t.foreground))
                    .on_click((_e, cx) => {
                      this.promptUndoText = null;
                      this.promptOptimizeSummary = null;
                      cx.notify();
                    })
                    .child("×"),
                ),
            ),
          ),
      )
      .child(
        h_flex()
          .gap(4)
          .flex_wrap()
          .items_center()
          .child(fieldLabel(tr("Session:", "会话:")))
          .child(chip("cron-sess-ephemeral", tr("Auto-clean", "自动清理"), this.formSessionMode === "ephemeral", (_e, cx) => {
            this.formSessionMode = "ephemeral";
            cx.notify();
          }))
          .child(chip("cron-sess-keep", tr("Keep", "保留会话"), this.formSessionMode === "keep", (_e, cx) => {
            this.formSessionMode = "keep";
            cx.notify();
          }))
          .child(chip("cron-sess-reuse", tr("Reuse warm", "复用常驻"), this.formSessionMode === "reuse", (_e, cx) => {
            this.formSessionMode = "reuse";
            cx.notify();
          }))
          .child(chip("cron-continuity", tr("Continuity", "携带上次输出"), this.formContinuity, (_e, cx) => {
            this.formContinuity = !this.formContinuity;
            cx.notify();
          })),
      )
      .child(
        h_flex()
          .justify_end()
          .gap(6)
          .child(
            div()
              .id("cron-form-submit")
              .px(12)
              .py(4)
              .rounded(6)
              .bg(accent)
              .text_color("#ffffff")
              .text_size(12)
              .font_medium()
              .cursor_pointer()
              .on_click((_e, cx) => this.submitForm(cx))
              .child(
                this.busyAction === "save"
                  ? tr("Saving...", "保存中...")
                  : this.editingJobId
                    ? tr("Save Changes", "保存修改")
                    : tr("Create Task", "创建任务"),
              ),
          ),
      );

    return div()
      .id("cron-form")
      .relative()
      .size_full()
      .min_w(0)
      .min_h(0)
      .overflow_hidden()
      .bg(t.raised)
      .border_b(1)
      .border_color(t.border)
      .child(
        div()
          .id("cron-form-scroll")
          .size_full()
          .min_w(0)
          .overflow_y_scrollbar()
          .child(formContent),
      );
  }

  renderJobRow(job, t) {
    const zh = isZh();
    const accent = t.accent ?? "#5b8def";
    const selected = this.selectedJobId === job.id;
    const isManual = job.schedule?.kind === "manual";
    const effectiveState = job.running
      ? "running"
      : isManual && job.state === "scheduled"
        ? "manual"
        : job.state;
    const dotColor = statusColor(effectiveState, t);
    const taskCode = formatTaskCode(job);
    const curAgentTarget = activeFocusedAgent();
    const { machine } = activeSpaceContext();
    const agentLabel = (job.agent ? stripMachineAgentPreset(job.agent, machine) : "")
      || (Array.isArray(job.argv) && job.argv[0])
      || job.target
      || "shell";
    const planeTag = `${String(job.kind || "acp").toUpperCase()}:${agentLabel}`;
    const effLabels = effortLabels(zh);
    const modelTag = job.model || job.effort
      ? [
          job.model || null,
          job.effort ? (effLabels[String(job.effort).toLowerCase()] ?? job.effort) : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : null;
    const rule = formatScheduleRule(job, zh);
    const nextInfo = formatJobNextRun(job, Date.now(), zh);
    const nextColor =
      nextInfo.tone === "warning"
        ? (t.warning ?? "#e5a93c")
        : nextInfo.tone === "muted"
          ? (t.dim ?? t.muted)
          : t.muted;

    const actionBtn = (id, label, onClick, opts = {}) => {
      const { danger = false, disabled = false, tooltip = null } =
        typeof opts === "boolean" ? { danger: opts } : opts;
      return div()
        .id(id)
        .px(6)
        .py(2)
        .rounded(4)
        .text_size(10.5)
        .text_color(disabled ? (t.dim ?? t.muted) : danger ? (t.danger ?? "#e5534b") : t.muted)
        .bg(disabled ? (t.raised ?? t.background) : t.background)
        .border_1()
        .border_color(disabled ? (withAlpha(t.border, "66") ?? t.border) : t.border)
        .when(disabled, (el) => el.opacity(0.5))
        .when(!disabled, (el) =>
          el
            .cursor_pointer()
            .hover((s) => s.bg(t.hover).text_color(danger ? (t.danger ?? "#e5534b") : t.foreground))
            .on_click((_e, cx) => {
              cx.stop_propagation();
              return onClick(cx);
            }),
        )
        .when(Boolean(tooltip), (el) => el.tooltip(tooltip))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .child(label);
    };

    return v_flex()
      .id(`cron-job-${job.id}`)
      .flex_none()
      .w_full()
      .min_w(0)
      .px(10)
      .py(8)
      .gap(4)
      .border_b(1)
      .border_color(t.border)
      .bg(selected ? (t.selection ?? t.hover) : t.background)
      .cursor_pointer()
      .hover((s) => s.bg(selected ? (t.selection ?? t.hover) : t.hover))
      .on_click((_e, cx) => {
        this.selectedJobId = job.id;
        this.outputSeq += 1;
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadingOutput = false;
        this.runOutputCollapsed = true;
        this.confirmEmptyTrash = false;
        this.confirmPurgeRunId = null;
        this.loadRuns(cx, false);
        cx.notify();
      })
      .child(
        h_flex()
          .items_center()
          .gap(6)
          .min_w(0)
          .child(div().size(7).rounded_full().flex_none().bg(dotColor))
          .when(Boolean(taskCode), (el) =>
            el.child(
              div()
                .id(`cron-job-code-${job.id}`)
                .flex_none()
                .px(5)
                .py(1)
                .rounded(4)
                .bg(withAlpha(accent, "18") ?? t.raised)
                .border_1()
                .border_color(withAlpha(accent, "44") ?? t.border)
                .text_size(10.5)
                .font_semibold()
                .text_color(accent)
                .cursor_pointer()
                .hover((s) => s.bg(withAlpha(accent, "2c") ?? t.hover))
                .tooltip(
                  tr(
                    `Click to copy ${taskCode} (invoke in any Agent via /task ${taskCode} or mention ${taskCode})`,
                    `点击复制任务编号 ${taskCode}（可在 Agent 中输入 /task ${taskCode} 或直接提及 ${taskCode} 执行）`,
                  ),
                )
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_click((_e, cx) => {
                  cx.stop_propagation();
                  try { cx?.write_to_clipboard?.(taskCode); } catch {}
                  toastInfo(
                    tr(`Copied ${taskCode}`, `已复制任务编号 ${taskCode}`),
                    tr(`Use /task ${taskCode} or mention ${taskCode} in any Agent`, `可在 Agent 中输入 /task ${taskCode} 或直接提及 ${taskCode}`),
                  );
                })
                .child(taskCode),
            ),
          )
          .child(div().flex_1().min_w(0).truncate().font_medium().text_size(12.5).text_color(t.foreground).child(job.name || job.id))
          .child(
            div()
              .flex_none()
              .px(5)
              .py(1)
              .rounded(4)
              .bg(t.raised)
              .border_1()
              .border_color(t.border)
              .text_size(10)
              .text_color(t.muted)
              .child(planeTag),
          )
          .when(Boolean(modelTag), (el) =>
            el.child(
              div()
                .flex_none()
                .max_w(150)
                .truncate()
                .px(5)
                .py(1)
                .rounded(4)
                .bg(t.raised)
                .border_1()
                .border_color(t.border)
                .text_size(10)
                .text_color(t.dim ?? t.muted)
                .child(modelTag),
            ),
          )
          .child(
            div()
              .flex_none()
              .text_size(10.5)
              .text_color(dotColor)
              .child(badgeLabel(effectiveState)),
          ),
      )
      .child(
        h_flex()
          .id(`cron-job-rule-${job.id}`)
          .items_center()
          .gap(6)
          .min_w(0)
          .text_size(11)
          .text_color(t.muted)
          .child(div().flex_none().text_color(t.dim ?? t.muted).child(tr("Rule:", "规则:")))
          .child(div().min_w(0).truncate().text_color(t.foreground).child(rule.label))
          .when(Boolean(rule.expr), (el) =>
            el.child(div().flex_none().text_size(10).text_color(t.dim ?? t.muted).child(`(${rule.expr})`)),
          )
          .when(Boolean(rule.timezone), (el) =>
            el.child(div().flex_none().text_size(10).text_color(t.dim ?? t.muted).child(`[${rule.timezone}]`)),
          )
          .when(Boolean(rule.repeat), (el) =>
            el.child(div().flex_none().text_size(10).text_color(t.dim ?? t.muted).child(`· ${rule.repeat}`)),
          ),
      )
      .child(
        h_flex()
          .id(`cron-job-next-${job.id}`)
          .items_center()
          .gap(8)
          .min_w(0)
          .text_size(11)
          .child(div().flex_1().min_w(0).truncate().text_color(nextColor).child(nextInfo.text))
          .when(Boolean(job.last_status), (el) =>
            el.child(
              div()
                .flex_none()
                .text_color(statusColor(job.last_status, t))
                .child(`${tr("Last", "上次")}: ${badgeLabel(job.last_status)}`),
            ),
          ),
      )
      .when(Boolean(job.prompt), (el) =>
        el.child(div().w_full().truncate().text_size(11).text_color(t.dim ?? t.muted).child(String(job.prompt).replace(/\s+/g, " "))),
      )
      .child(
        h_flex()
          .gap(4)
          .pt(2)
          .flex_wrap()
          .when(!job.running, (el) =>
            el
              .child(
                actionBtn(
                  `cron-run-current-${job.id}`,
                  tr("Run in Current", "当前 Agent 执行"),
                  (cx) => this.actOnJob("run-current", job, cx),
                  {
                    disabled: !curAgentTarget,
                    tooltip: curAgentTarget
                      ? tr(`Run in current Agent (${curAgentTarget})`, `在当前选中的 Agent (${curAgentTarget}) 中执行`)
                      : tr("Select a live Agent first", "未选中可用 Agent，无法在当前 Agent 执行"),
                  },
                ),
              )
              .child(
                actionBtn(
                  `cron-run-${job.id}`,
                  tr("Run in New Agent", "新开 Agent 执行"),
                  (cx) => this.actOnJob("run-new", job, cx),
                ),
              ),
          )
          .when(Boolean(job.running), (el) =>
            el.child(actionBtn(`cron-cancel-${job.id}`, tr("Stop Run", "停止本次"), (cx) => this.actOnJob("cancel", job, cx), true)),
          )
          .when(job.state === "paused" || !job.enabled, (el) =>
            el.child(actionBtn(`cron-resume-${job.id}`, tr("Resume", "恢复"), (cx) => this.actOnJob("resume", job, cx))),
          )
          .when(!isManual && job.enabled && job.state === "scheduled", (el) =>
            el.child(actionBtn(`cron-pause-${job.id}`, tr("Pause", "暂停"), (cx) => this.actOnJob("pause", job, cx))),
          )
          .child(actionBtn(`cron-edit-${job.id}`, tr("Edit", "编辑"), (cx) => this.openEditForm(job, cx)))
          .child(actionBtn(`cron-rm-${job.id}`, tr("Delete", "删除"), (cx) => this.actOnJob("rm", job, cx), true))
          .when(Boolean(job.active_target || job.warm_target), (el) => {
            const targetAddr = job.active_target || job.warm_target;
            const qualifiedTarget = qualifyTargetAddress(targetAddr) || targetAddr;
            return el.child(
              actionBtn(`cron-focus-${job.id}`, `${tr("Inspect", "查看")} ${targetAddr}`, () => {
                run("agent.focus", { terminal: qualifiedTarget });
              }),
            );
          }),
      );
  }

  renderRunsPane(t) {
    const accent = t.accent ?? "#5b8def";
    const danger = t.danger ?? "#e5534b";
    const zh = isZh();
    const isTrashView = this.runsViewMode === "trash";
    const list = isTrashView ? this.trashedRuns : this.runs;
    const trashedBadgeCount = isTrashView ? this.trashedRuns.length : this.trashedCount;
    const hasClearableRuns = !isTrashView && this.runs.some((r) => r.status !== "running");
    const selectedRun = this.selectedRunId ? list.find((r) => r.run_id === this.selectedRunId) ?? null : null;
    const now = Date.now();

    const miniBtn = (id, label, onClick, opts = {}) => {
      const toneDanger = Boolean(opts.danger);
      const toneAccent = Boolean(opts.accent);
      return div()
        .id(id)
        .h(20)
        .px(6)
        .flex_none()
        .flex()
        .items_center()
        .rounded(4)
        .text_size(10.5)
        .font_medium()
        .border_1()
        .border_color(toneDanger ? (withAlpha(danger, "66") ?? danger) : toneAccent ? accent : t.border)
        .bg(
          toneDanger
            ? (withAlpha(danger, "18") ?? t.background)
            : toneAccent
              ? (withAlpha(accent, "18") ?? t.selection ?? t.hover)
              : t.background,
        )
        .text_color(toneDanger ? danger : toneAccent ? t.foreground : t.muted)
        .cursor_pointer()
        .hover((s) =>
          s
            .bg(toneDanger ? (withAlpha(danger, "28") ?? t.hover) : t.hover)
            .text_color(toneDanger ? danger : t.foreground),
        )
        .when(Boolean(opts.tooltip), (b) => b.tooltip(opts.tooltip))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          return onClick(cx);
        })
        .child(label);
    };

    const header = h_flex()
      .id("cron-runs-header")
      .flex_none()
      .h(28)
      .px(10)
      .gap(6)
      .items_center()
      .justify_between()
      .bg(t.raised)
      .border_b(1)
      .border_color(t.border)
      .child(
        h_flex()
          .gap(6)
          .items_center()
          .min_w(0)
          .when(isTrashView, (el) =>
            el
              .child(
                div()
                  .id("cron-runs-back")
                  .h(20)
                  .px(6)
                  .flex_none()
                  .flex()
                  .items_center()
                  .rounded(4)
                  .text_size(10.5)
                  .text_color(t.muted)
                  .bg(t.background)
                  .border_1()
                  .border_color(t.border)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                  .on_click((_e, cx) => this.setRunsViewMode("active", cx))
                  .child(tr("← Back", "← 返回")),
              )
              .child(svg("mods/workspace-chrome/archive.svg").size(12).flex_none().text_color(t.muted))
              .child(
                div()
                  .text_size(11.5)
                  .font_medium()
                  .text_color(t.foreground)
                  .truncate()
                  .child(tr(`Recycle Bin (${trashedBadgeCount})`, `回收站 (${trashedBadgeCount})`)),
              ),
          )
          .when(!isTrashView, (el) =>
            el
              .child(div().text_size(11.5).font_medium().text_color(t.muted).child(tr("Run History & Output", "执行历史与输出")))
              .child(div().text_size(11).text_color(t.dim ?? t.muted).child(`${this.runs.length}`)),
          ),
      )
      .child(
        h_flex()
          .gap(4)
          .flex_none()
          .items_center()
          .when(!isTrashView && hasClearableRuns, (el) =>
            el.child(
              miniBtn(
                "cron-runs-clear",
                tr("Clear", "清空"),
                (cx) => this.clearJobRuns(cx),
                { tooltip: tr("Move finished runs to recycle bin", "将已结束的执行历史移入回收站") },
              ),
            ),
          )
          .when(!isTrashView, (el) =>
            el.child(
              h_flex()
                .id("cron-runs-recycle")
                .h(20)
                .px(trashedBadgeCount > 0 ? 5 : 4)
                .gap(3)
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(5)
                .text_size(10.5)
                .text_color(trashedBadgeCount > 0 ? t.muted : (t.dim ?? t.muted))
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .tooltip(
                  trashedBadgeCount > 0
                    ? tr(`Run recycle bin (${trashedBadgeCount})`, `执行历史回收站 (${trashedBadgeCount})`)
                    : tr("Run recycle bin", "执行历史回收站"),
                )
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_click((_e, cx) => this.setRunsViewMode("trash", cx))
                .child(svg("mods/workspace-chrome/archive.svg").size(13))
                .when(trashedBadgeCount > 0, (b) =>
                  b.child(div().font_semibold().text_color(t.foreground).child(String(trashedBadgeCount))),
                ),
            ),
          )
          .when(isTrashView && list.length > 0, (el) =>
            el
              .child(
                miniBtn(
                  "cron-trash-restore-all",
                  tr("Restore All", "全部恢复"),
                  (cx) => this.restoreAllTrashedRuns(cx),
                  { accent: true, tooltip: tr("Restore all runs in recycle bin", "恢复回收站中的全部执行记录") },
                ),
              )
              .when(!this.confirmEmptyTrash, (e2) =>
                e2.child(
                  miniBtn(
                    "cron-trash-empty",
                    tr("Empty", "清空回收站"),
                    (cx) => {
                      this.confirmEmptyTrash = true;
                      this.confirmPurgeRunId = null;
                      cx.notify();
                    },
                    { danger: true, tooltip: tr("Permanently delete all trashed runs & outputs", "彻底清空回收站并删除归档输出文件") },
                  ),
                ),
              )
              .when(this.confirmEmptyTrash, (e2) =>
                e2
                  .child(
                    miniBtn(
                      "cron-trash-empty-confirm",
                      tr("Confirm Empty", "确认清空"),
                      (cx) => this.emptyRunsTrash(cx),
                      { danger: true },
                    ),
                  )
                  .child(
                    miniBtn(
                      "cron-trash-empty-cancel",
                      tr("Cancel", "取消"),
                      (cx) => {
                        this.confirmEmptyTrash = false;
                        cx.notify();
                      },
                    ),
                  ),
              ),
          ),
      );

    const hasOutputOpen = Boolean(
      this.outputContent || this.loadingOutput || (selectedRun && !this.runOutputCollapsed),
    );
    const cleanedOutputContent = this.outputContent ? sanitizeCronOutputText(this.outputContent) : "";

    const renderOutputViewer = (runRec) => {
      const isSelConfirmingPurge = Boolean(
        isTrashView && runRec && this.confirmPurgeRunId === runRec.run_id,
      );
      const outputKey = runRec?.run_id || this.selectedRunId || "current";
      return v_flex()
        .id("cron-output-viewer")
        .flex_none()
        .w_full()
        .min_w(0)
        .p(10)
        .gap(6)
        .bg(t.raised)
        .border_b(1)
        .border_color(t.border)
        .overflow_hidden()
        .child(
          h_flex()
            .w_full()
            .min_w(0)
            .items_center()
            .justify_between()
            .gap(6)
            .child(
              h_flex()
                .items_center()
                .gap(6)
                .min_w(0)
                .child(div().flex_none().text_size(11).font_medium().text_color(t.muted).child(tr("Archived Output", "归档输出")))
                .when(Boolean(runRec?.run_id), (b) =>
                  b.child(div().min_w(0).truncate().text_size(10.5).text_color(t.dim ?? t.muted).child(runRec.run_id)),
                )
                .when(isTrashView, (b) =>
                  b.child(
                    div()
                      .flex_none()
                      .px(5)
                      .py(1)
                      .rounded(4)
                      .bg(t.background)
                      .border_1()
                      .border_color(t.border)
                      .text_size(10)
                      .text_color(t.dim ?? t.muted)
                      .child(tr("In Recycle Bin", "回收站")),
                  ),
                ),
            )
            .child(
              h_flex()
                .gap(4)
                .flex_none()
                .items_center()
                .child(
                  miniBtn(
                    "cron-output-collapse",
                    tr("Collapse", "收起"),
                    (cx) => this.collapseRunOutput(cx),
                    { tooltip: tr("Collapse run output", "收起执行输出") },
                  ),
                )
                .when(Boolean(runRec) && !isTrashView && runRec.status !== "running", (b) =>
                  b.child(
                    miniBtn(
                      "cron-output-trash",
                      tr("Move to Bin", "移入回收站"),
                      (cx) => this.trashRun(runRec, cx),
                      { danger: true },
                    ),
                  ),
                )
                .when(Boolean(runRec) && isTrashView, (b) =>
                  b
                    .child(
                      miniBtn(
                        "cron-output-restore",
                        tr("Restore", "恢复"),
                        (cx) => this.restoreRun(runRec, cx),
                        { accent: true },
                      ),
                    )
                    .when(!isSelConfirmingPurge, (b2) =>
                      b2.child(
                        miniBtn(
                          "cron-output-purge",
                          tr("Delete Permanently", "彻底删除"),
                          (cx) => {
                            this.confirmPurgeRunId = runRec.run_id;
                            this.confirmEmptyTrash = false;
                            cx.notify();
                          },
                          { danger: true },
                        ),
                      ),
                    )
                    .when(isSelConfirmingPurge, (b2) =>
                      b2
                        .child(
                          miniBtn(
                            "cron-output-purge-confirm",
                            tr("Confirm Delete", "确认删除"),
                            (cx) => this.purgeRun(runRec, cx),
                            { danger: true },
                          ),
                        )
                        .child(
                          miniBtn(
                            "cron-output-purge-cancel",
                            tr("Cancel", "取消"),
                            (cx) => {
                              this.confirmPurgeRunId = null;
                              cx.notify();
                            },
                          ),
                        ),
                    ),
                ),
            ),
        )
        .child(
          div()
            .id("cron-output-body")
            .w_full()
            .min_w(0)
            .overflow_hidden()
            .text_size(12)
            .line_height("19px")
            .text_color(this.loadingOutput || !cleanedOutputContent ? t.muted : t.foreground)
            .child(
              this.loadingOutput
                ? div().w_full().min_w(0).whitespace_normal().child(tr("Loading output…", "正在加载输出…"))
                : cleanedOutputContent
                  ? typeof TextView?.markdown === "function"
                    ? TextView.markdown(`cron-output-md-${outputKey}`, cleanedOutputContent, this.mdOptions(t))
                        .w_full()
                        .min_w(0)
                        .selectable(true)
                        .scrollable(false)
                    : div().w_full().min_w(0).whitespace_normal().child(cleanedOutputContent)
                  : div().w_full().min_w(0).whitespace_normal().child(tr("No readable output recorded", "暂无可读输出内容")),
            ),
        );
    };

    const renderRow = (r) => {
      const isSel = this.selectedRunId === r.run_id;
      const isExpanded = Boolean(isSel && hasOutputOpen);
      const c = statusColor(r.status, t);
      const isConfirmingPurge = isTrashView && this.confirmPurgeRunId === r.run_id;
      const trashAge = isTrashView && r.trashed_at_ms ? formatTrashAge(r.trashed_at_ms, now, zh) : "";
      const previewText = sanitizeCronPreviewText(r.error || r.output_preview || "");
      const hasExpandable = Boolean(r.output_path || previewText || isExpanded);

      return v_flex()
        .flex_none()
        .w_full()
        .min_w(0)
        .child(
          v_flex()
            .id(isTrashView ? `cron-trash-row-${r.run_id}` : `cron-run-row-${r.run_id}`)
            .flex_none()
            .w_full()
            .min_w(0)
            .px(10)
            .py(6)
            .gap(2)
            .border_b(1)
            .border_color(t.border)
            .bg(isExpanded ? (t.selection ?? t.hover) : t.background)
            .cursor_pointer()
            .hover((s) => s.bg(isExpanded ? (t.selection ?? t.hover) : t.hover))
            .tooltip(
              isExpanded
                ? tr("Click to collapse run output", "点击收起执行输出")
                : tr("Click to inspect run output", "点击展开查看执行输出"),
            )
            .on_click((_e, cx) => this.toggleRunOutput(r, cx))
            .child(
              h_flex()
                .w_full()
                .min_w(0)
                .items_center()
                .gap(6)
                .text_size(11.5)
                .child(
                  div()
                    .flex_none()
                    .w(10)
                    .text_size(10)
                    .text_color(isExpanded ? t.foreground : (t.dim ?? t.muted))
                    .child(hasExpandable ? (isExpanded ? "▾" : "▸") : "·"),
                )
                .child(div().size(6).rounded_full().flex_none().bg(c))
                .child(div().flex_none().font_medium().text_color(c).child(badgeLabel(r.status)))
                .child(div().flex_none().text_color(t.muted).child(r.trigger || ""))
                .when(Boolean(r.target), (el) => el.child(div().flex_none().text_color(t.muted).child(`[${r.target}]`)))
                .child(div().flex_1().min_w(0).truncate().text_color(t.dim ?? t.muted).child(formatShortTime(r.started_at, r.started_at_ms)))
                .when(typeof r.duration_ms === "number", (el) =>
                  el.child(div().flex_none().text_color(t.dim ?? t.muted).child(formatDuration(r.duration_ms))),
                )
                .when(Boolean(trashAge), (el) =>
                  el.child(
                    div()
                      .flex_none()
                      .text_size(10)
                      .text_color(t.dim ?? t.muted)
                      .child(zh ? `删除于 ${trashAge}` : `deleted ${trashAge}`),
                  ),
                )
                .when(!isTrashView && r.status !== "running", (el) =>
                  el.child(
                    div()
                      .id(`cron-run-trash-${r.run_id}`)
                      .size(20)
                      .flex_none()
                      .flex()
                      .items_center()
                      .justify_center()
                      .rounded(4)
                      .text_color(t.dim ?? t.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(danger))
                      .tooltip(tr("Move to recycle bin", "移入回收站"))
                      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        return this.trashRun(r, cx);
                      })
                      .child(svg("mods/workspace-chrome/x.svg").size(11)),
                  ),
                )
                .when(isTrashView, (el) =>
                  el
                    .child(
                      miniBtn(
                        `cron-trash-restore-${r.run_id}`,
                        tr("Restore", "恢复"),
                        (cx) => this.restoreRun(r, cx),
                        { accent: true, tooltip: tr("Restore run to history", "恢复到执行历史") },
                      ),
                    )
                    .when(!isConfirmingPurge, (e2) =>
                      e2.child(
                        div()
                          .id(`cron-trash-purge-${r.run_id}`)
                          .size(20)
                          .flex_none()
                          .flex()
                          .items_center()
                          .justify_center()
                          .rounded(4)
                          .text_color(t.dim ?? t.muted)
                          .cursor_pointer()
                          .hover((s) => s.bg(t.hover).text_color(danger))
                          .tooltip(tr("Delete permanently (removes archived output)", "彻底删除（同时删除归档输出文件）"))
                          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                          .on_click((_e, cx) => {
                            cx.stop_propagation();
                            this.confirmPurgeRunId = r.run_id;
                            this.confirmEmptyTrash = false;
                            cx.notify();
                          })
                          .child(svg("mods/workspace-chrome/x.svg").size(11)),
                      ),
                    )
                    .when(isConfirmingPurge, (e2) =>
                      e2
                        .child(
                          miniBtn(
                            `cron-trash-purge-confirm-${r.run_id}`,
                            tr("Confirm", "确认删除"),
                            (cx) => this.purgeRun(r, cx),
                            { danger: true },
                          ),
                        )
                        .child(
                          miniBtn(
                            `cron-trash-purge-cancel-${r.run_id}`,
                            tr("Cancel", "取消"),
                            (cx) => {
                              this.confirmPurgeRunId = null;
                              cx.notify();
                            },
                          ),
                        ),
                    ),
                ),
            )
            .when(Boolean(previewText), (el) =>
              el.child(
                div()
                  .w_full()
                  .min_w(0)
                  .pl(16)
                  .truncate()
                  .text_size(11)
                  .text_color(r.error ? danger : t.muted)
                  .child(previewText),
              ),
            ),
        )
        .when(isExpanded, (el) => el.child(renderOutputViewer(r)));
    };

    const renderedInlineOutput = Boolean(selectedRun && hasOutputOpen);

    return v_flex()
      .id("cron-runs-pane")
      .size_full()
      .min_w(0)
      .min_h(0)
      .bg(t.background)
      .child(header)
      .child(
        div()
          .relative()
          .flex_1()
          .w_full()
          .min_w(0)
          .min_h(0)
          .overflow_hidden()
          .child(
            v_flex()
              .id("cron-runs-scroll")
              .size_full()
              .min_w(0)
              .overflow_y_scrollbar()
              .children(list.map(renderRow))
              .when(hasOutputOpen && !renderedInlineOutput, (el) => el.child(renderOutputViewer(selectedRun)))
              .when(list.length === 0, (el) =>
                el.child(
                  v_flex()
                    .flex_none()
                    .w_full()
                    .min_w(0)
                    .p(14)
                    .gap(8)
                    .child(
                      div()
                        .text_size(12)
                        .text_color(t.dim ?? t.muted)
                        .whitespace_normal()
                        .child(
                          isTrashView
                            ? tr(
                                "Recycle bin is empty. Deleted run history and archived outputs can be inspected, restored, or permanently deleted here.",
                                "回收站为空，删除的执行历史与归档输出可在这里查看、恢复或彻底删除。",
                              )
                            : tr("No runs recorded yet", "暂无执行记录"),
                        ),
                    )
                    .when(!isTrashView && this.trashedCount > 0, (el2) =>
                      el2.child(
                        h_flex()
                          .id("cron-runs-recycle-empty-btn")
                          .px(8)
                          .h(26)
                          .gap(6)
                          .items_center()
                          .rounded(6)
                          .bg(t.raised)
                          .border_1()
                          .border_color(t.border)
                          .text_size(11.5)
                          .text_color(t.foreground)
                          .cursor_pointer()
                          .hover((s) => s.bg(t.hover))
                          .on_click((_e, cx) => this.setRunsViewMode("trash", cx))
                          .child(svg("mods/workspace-chrome/archive.svg").size(13).text_color(t.muted))
                          .child(
                            tr(
                              `Recycle bin (${this.trashedCount} recoverable)`,
                              `打开回收站（${this.trashedCount} 条可恢复）`,
                            ),
                          ),
                      ),
                    ),
                ),
              ),
          ),
      );
  }

  render(cx) {
    this.consumePendingDraft(cx);
    const t = theme();
    const accent = t.accent ?? "#5b8def";
    const runningCount = this.status?.running_jobs ?? this.jobs.filter((j) => j.running).length;
    const schedOk = this.status?.scheduler_running !== false;

    const jobsPane = div()
      .id("cron-jobs-pane")
      .relative()
      .size_full()
      .min_w(0)
      .min_h(0)
      .overflow_hidden()
      .child(
        v_flex()
          .id("cron-jobs-list")
          .size_full()
          .min_w(0)
          .overflow_y_scrollbar()
          .children(this.jobs.map((job) => this.renderJobRow(job, t)))
          .when(this.jobs.length === 0, (el) =>
            el.child(
              div()
                .p(16)
                .text_size(12)
                .text_color(t.muted)
                .whitespace_normal()
                .child(
                  this.loading
                    ? tr("Loading tasks…", "正在加载任务…")
                    : tr("No tasks yet. Click '+ New' to create a manual or scheduled ACP/CLI agent task.", "暂无任务。点击「+ 新建」为 ACP 或 CLI Agent 创建手动或定时执行的任务。"),
                ),
            ),
          ),
      );

    const runsPane = this.renderRunsPane(t);

    return v_flex()
      .id("cron-panel")
      .size_full()
      .min_h(0)
      .rounded(10)
      .overflow_hidden()
      .bg(t.background)
      .border_1()
      .border_color(t.border)
      .text_color(t.foreground)
      .text_size(13)
      .track_focus(this.handle)
      .child(
        h_flex()
          .id("cron-header")
          .h(40)
          .flex_none()
          .w_full()
          .px(12)
          .gap(8)
          .items_center()
          .bg(t.raised)
          .border_b(1)
          .border_color(t.border)
          .child(svg("mods/cron/cron.svg").size(14).flex_none().text_color(t.foreground))
          .child(div().font_semibold().text_size(13).text_color(t.foreground).child(tr("Tasks", "任务")))
          .child(
            div()
              .flex_1()
              .min_w(0)
              .truncate()
              .text_size(11)
              .text_color(runningCount > 0 ? (t.warning ?? "#e5a93c") : t.muted)
              .child(
                runningCount > 0
                  ? tr(`${runningCount} running`, `${runningCount} 个运行中`)
                  : schedOk
                    ? tr(`${this.jobs.length} tasks`, `${this.jobs.length} 个任务`)
                    : tr("scheduler stopped", "调度器未运行"),
              ),
          )
          .child(
            div()
              .id("cron-refresh")
              .px(7)
              .py(3)
              .rounded(5)
              .text_size(11.5)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click((_e, cx) => this.refresh(cx, false))
              .child(tr("Refresh", "刷新")),
          )
          .child(
            div()
              .id("cron-new-btn")
              .px(8)
              .py(3)
              .rounded(5)
              .bg(accent)
              .text_color("#ffffff")
              .text_size(11.5)
              .font_medium()
              .cursor_pointer()
              .on_click((_e, cx) => {
                if (this.formOpen) {
                  this.formOpen = false;
                  this.modelPickerOpen = false;
                  cx.notify();
                } else {
                  this.openCreateForm(cx);
                }
              })
              .child(this.formOpen ? tr("Cancel", "取消") : tr("+ New", "+ 新建")),
          ),
      )
      .when(Boolean(this.error), (el) =>
        el.child(
          div()
            .flex_none()
            .w_full()
            .px(10)
            .py(6)
            .bg(t.raised)
            .border_b(1)
            .border_color(t.border)
            .text_size(11.5)
            .text_color(t.danger ?? "#e5534b")
            .whitespace_normal()
            .child(this.error),
        ),
      )
      .child(
        this.formOpen
          ? v_resizable("cron-split-with-form")
              .flex_1()
              .min_h(0)
              .w_full()
              .on_resize((sizes) => {
                if (Array.isArray(sizes)) {
                  if (typeof sizes[0] === "number") {
                    this.formHeight = Math.max(MIN_FORM_HEIGHT, Math.min(MAX_FORM_HEIGHT, Math.round(sizes[0])));
                  }
                  if (typeof sizes[1] === "number") {
                    this.topHeight = Math.max(MIN_TOP_HEIGHT, Math.min(MAX_TOP_HEIGHT, Math.round(sizes[1])));
                  }
                }
              })
              .child(
                resizable_panel()
                  .size(this.formHeight)
                  .size_range(MIN_FORM_HEIGHT, MAX_FORM_HEIGHT)
                  .child(this.renderForm(t)),
              )
              .child(
                resizable_panel()
                  .size(this.topHeight)
                  .size_range(MIN_TOP_HEIGHT, MAX_TOP_HEIGHT)
                  .child(jobsPane),
              )
              .child(resizable_panel().size_range(MIN_TOP_HEIGHT).child(runsPane))
          : v_resizable("cron-split")
              .flex_1()
              .min_h(0)
              .w_full()
              .on_resize((sizes) => {
                if (Array.isArray(sizes) && typeof sizes[0] === "number") {
                  this.topHeight = Math.max(MIN_TOP_HEIGHT, Math.min(MAX_TOP_HEIGHT, Math.round(sizes[0])));
                }
              })
              .child(
                resizable_panel()
                  .size(this.topHeight)
                  .size_range(MIN_TOP_HEIGHT, MAX_TOP_HEIGHT)
                  .child(jobsPane),
              )
              .child(resizable_panel().size_range(MIN_TOP_HEIGHT).child(runsPane)),
      );
  }
}
