import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, v_resizable, resizable_panel, InputState, Input, TextareaState, Textarea, TextView } from "gpui-base";
import { agents, terminals, panes, spaces, machines, focused, theme, settings, h2, checking, run, notify, shared, setShared } from "herdr";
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
import { renderGroupedJobsList, statusColor, withAlpha } from "./groups.js";
import { splitMachineAddress, runTargetOf, resolveExistingRunTarget, focusResolvedTarget, pickFocusedAgent } from "./run_target.js";
import { renderRunsPaneView } from "./runs_pane.js";
import {
  ALL_DEVICES_KEY,
  normalizeMachineName,
  jobMachineOf,
  deviceKeyOf,
  deviceFromKey,
  deviceLabel,
  jobIdentityKey,
  formatCopyTaskCode,
  collectCronDevices,
  filterJobsByDevice,
  defaultFolderForDevice,
  renderDeviceBadge,
  renderDeviceFilterBar,
  renderFormDevicePicker,
  buildCronCreateArgs,
  buildCronEditArgs,
} from "./machines.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);
const hostList = (fn, ...args) => (typeof fn === "function" ? fn(...args) : null);

const POLL_INTERVAL_MS = 5000;
const MAX_OUTPUT_CHARS = 24000;
const MIN_FORM_HEIGHT = 140;
const MAX_FORM_HEIGHT = 760;
const DEFAULT_FORM_HEIGHT = 360;
const MIN_TOP_HEIGHT = 110;
const MAX_TOP_HEIGHT = 680;
const DEFAULT_TOP_HEIGHT = 260;
const PURPLE = "#a855f7";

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
  const selected = hostList(shared, "agents.selected");
  return pickFocusedAgent(
    hostList(agents),
    hostList(focused),
    typeof selected === "string" && selected.trim() ? selected.trim() : null,
  );
}

function qualifyTargetAddress(target, machine = null) {
  const raw = typeof target === "string" ? target.trim() : "";
  if (!raw) return null;
  if (raw.includes("/")) return raw;
  const m = normalizeMachineName(machine);
  return m ? `${m}/${raw}` : raw;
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
    this.machineStatuses = [];
    this.deviceFilter = ALL_DEVICES_KEY;
    this.selectedJobId = null;
    this.selectedJobKey = null;
    this.selectedRunId = null;
    this.foldedGroups = new Set();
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
    this.formMachine = activeSpaceContext().machine;
    this.formInitialMachine = this.formMachine;
    this.formAgent = "claude";
    this.formModel = "";
    this.formEffort = "";
    this.modelPickerOpen = false;
    this.formSessionMode = "ephemeral"; // "ephemeral" | "keep" | "reuse"
    this.formContinuity = false;
    this.agentCatalog = (typeof shared === "function" ? shared(AGENT_CATALOG_KEY) : null) ?? {};
    this.agentCatalogsByMachine = {};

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

  allDevices() {
    return collectCronDevices({
      machinesList: hostList(machines) ?? [],
      spacesList: hostList(spaces) ?? [],
      jobs: this.jobs,
      machineStatuses: this.machineStatuses,
      isZh: isZh(),
    });
  }

  visibleJobs() {
    return filterJobsByDevice(this.jobs, this.deviceFilter);
  }

  selectedJob() {
    if (this.selectedJobKey) {
      const hit = this.jobs.find((j) => jobIdentityKey(j) === this.selectedJobKey);
      if (hit) return hit;
    }
    if (this.selectedJobId) {
      return this.visibleJobs().find((j) => j.id === this.selectedJobId) ?? this.jobs.find((j) => j.id === this.selectedJobId) ?? null;
    }
    return null;
  }

  setSelectedJob(job) {
    this.selectedJobId = job?.id ?? null;
    this.selectedJobKey = job ? jobIdentityKey(job) : null;
  }

  runMachineOf(rec) {
    if (rec && typeof rec === "object" && "machine" in rec) return jobMachineOf(rec);
    const sel = this.selectedJob();
    if (sel) return jobMachineOf(sel);
    if (this.deviceFilter !== ALL_DEVICES_KEY) return deviceFromKey(this.deviceFilter);
    return null;
  }

  setDeviceFilter(key, cx) {
    const next = key || ALL_DEVICES_KEY;
    if (this.deviceFilter === next) return;
    this.deviceFilter = next;
    const vis = this.visibleJobs();
    const cur = this.selectedJob();
    if (!cur || !vis.some((j) => jobIdentityKey(j) === jobIdentityKey(cur))) {
      this.setSelectedJob(vis[0] ?? null);
    }
    this.collapseRunOutput(null);
    this.confirmEmptyTrash = false;
    this.confirmPurgeRunId = null;
    cx?.notify?.();
    this.loadRuns(cx, false);
  }

  selectFormDevice(machine, cx) {
    const prev = normalizeMachineName(this.formMachine);
    const next = normalizeMachineName(machine);
    if (prev === next) return;
    const sp = hostList(spaces) ?? [];
    const foc = hostList(focused);
    const curCwd = String(this.cwdInput?.value?.() ?? "").trim();
    const prevDefault = defaultFolderForDevice(prev, sp, foc);
    this.formMachine = next;
    if (!curCwd || curCwd === prevDefault) {
      this.cwdInput.set_value(defaultFolderForDevice(next, sp, foc));
    }
    const cached = this.agentCatalogsByMachine[deviceKeyOf(next)];
    if (cached) this.agentCatalog = cached;
    this.loadAgentCatalog(cx, next);
    cx?.notify?.();
  }

  loadAgentCatalog(cx, targetMachine = undefined) {
    if (typeof checking === "function" && checking()) return;
    const machine = targetMachine !== undefined ? normalizeMachineName(targetMachine) : normalizeMachineName(this.formMachine);
    const work = async (acx) => {
      try {
        const args = ["drove", "settings", "--json", ...(machine ? ["--on", machine] : [])];
        const res = await h2(args, { timeout: 5000 });
        if (res?.code === 0 && res.stdout) {
          const parsed = JSON.parse(res.stdout);
          const catalog = normalizeAgentCatalog(parsed?.agents?.agents);
          if (Object.keys(catalog).length > 0) {
            this.agentCatalogsByMachine[deviceKeyOf(machine)] = catalog;
            if (normalizeMachineName(this.formMachine) === machine) {
              this.agentCatalog = catalog;
            }
            if (!machine && typeof setShared === "function") setShared(AGENT_CATALOG_KEY, catalog);
            acx?.notify?.();
          }
        }
      } catch {}
    };
    if (typeof cx?.spawn === "function") return cx.spawn(work);
    return work(cx);
  }

  async runCron(args, optsOrTimeout = 30000) {
    const opts = typeof optsOrTimeout === "number" ? { timeout: optsOrTimeout } : (optsOrTimeout ?? {});
    const timeout = opts.timeout ?? 30000;
    const hasMachine = "machine" in opts && opts.machine !== undefined;
    const machine = hasMachine ? normalizeMachineName(opts.machine) : undefined;
    const sep = args.indexOf("--");
    const head = sep >= 0 ? args.slice(0, sep) : args;
    const tail = sep >= 0 ? args.slice(sep) : [];
    const full = ["cron", ...head];
    if (machine) {
      full.push("--on", machine);
    } else if (machine === null && (head[0] === "ls" || head[0] === "runs") && !head.includes("--here")) {
      full.push("--here");
    }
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

  resolveRunTarget(rec) {
    return resolveExistingRunTarget(runTargetOf(rec, this.jobs), {
      machine: this.runMachineOf(rec),
      agents: hostList(agents),
      terminals: hostList(terminals),
      panes: hostList(panes),
      trashed: hostList(shared, "agents.trash"),
    });
  }

  focusRunTarget(rec) {
    return focusResolvedTarget(this.resolveRunTarget(rec), { run, setShared });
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
    if (this.runsViewMode !== "trash") this.focusRunTarget(runRecord);
    if (this.confirmPurgeRunId && this.confirmPurgeRunId !== runRecord.run_id) {
      this.confirmPurgeRunId = null;
    }
    if (runRecord.output_path) {
      this.loadOutput(runRecord.run_id, cx, this.runMachineOf(runRecord));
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
    const sel = this.selectedJob();
    const targetMachine = sel
      ? jobMachineOf(sel)
      : this.deviceFilter !== ALL_DEVICES_KEY
        ? deviceFromKey(this.deviceFilter)
        : undefined;
    const args = ["runs", "--limit", "30"];
    if (isTrash) args.push("--trash");
    if (sel?.id || this.selectedJobId) args.push(sel?.id ?? this.selectedJobId);
    try {
      const res = await this.runCron(args, { machine: targetMachine });
      if (seq !== this.runsSeq) return;
      const list = (Array.isArray(res?.runs) ? res.runs : []).map((r) =>
        targetMachine && !r?.machine ? { ...r, machine: targetMachine } : r,
      );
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
          await this.fetchOutputData(this.selectedRunId, this.runMachineOf(curRun));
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

  async fetchOutputData(runId, targetMachine = undefined) {
    if (!runId) return;
    const seq = ++this.outputSeq;
    const rec = this.visibleRuns().find((r) => r.run_id === runId);
    const machine = targetMachine !== undefined ? normalizeMachineName(targetMachine) : this.runMachineOf(rec);
    this.loadingOutput = true;
    try {
      const res = await this.runCron(["output", runId], { machine });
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
          this.runCron(["status"], { machine: null }).catch(() => null),
        ]);
        if (seq !== this.refreshSeq) return;
        this.jobs = Array.isArray(listRes?.jobs) ? listRes.jobs : [];
        this.machineStatuses = Array.isArray(listRes?.machines) ? listRes.machines : [];
        this.status = statusRes;
        this.error = null;
        const vis = this.visibleJobs();
        const cur = this.selectedJob();
        if (!cur || !vis.some((j) => jobIdentityKey(j) === jobIdentityKey(cur))) {
          this.setSelectedJob(vis[0] ?? null);
        } else {
          this.setSelectedJob(cur);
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

  loadOutput(runId, cx, targetMachine = undefined) {
    if (!runId || (typeof checking === "function" && checking())) return;
    this.loadingOutput = true;
    cx?.notify?.();
    const work = async (acx) => {
      await this.fetchOutputData(runId, targetMachine);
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
    const isDraft = Boolean(draft && typeof draft === "object");
    const sp = hostList(spaces) ?? [];
    const foc = hostList(focused);
    const targetMachine = isDraft && "machine" in draft
      ? normalizeMachineName(draft.machine)
      : this.deviceFilter !== ALL_DEVICES_KEY
        ? deviceFromKey(this.deviceFilter)
        : activeSpaceContext().machine;
    const defaultFolder = defaultFolderForDevice(targetMachine, sp, foc);
    const draftKind = isDraft && draft.kind === "cli" ? "cli" : "acp";
    const draftAgent = isDraft && typeof draft.agent === "string" && draft.agent.trim()
      ? stripMachineAgentPreset(draft.agent, targetMachine)
      : "claude";
    const draftModel = isDraft && typeof draft.model === "string" ? draft.model.trim() : "";
    const draftEffort = isDraft && typeof draft.effort === "string" ? draft.effort.trim().toLowerCase() : "";
    const draftName = isDraft && typeof draft.name === "string" ? draft.name.trim() : "";
    const draftPrompt = isDraft && typeof draft.prompt === "string" ? draft.prompt : "";
    const draftCwd = isDraft && typeof draft.cwd === "string" && draft.cwd.trim() ? draft.cwd.trim() : defaultFolder;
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
    this.formMachine = targetMachine;
    this.formInitialMachine = targetMachine;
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
    this.loadAgentCatalog(cx, targetMachine);
    cx?.notify?.();
  }

  openEditForm(job, cx) {
    const jobMachine = jobMachineOf(job);
    const cleanAgent = job.agent ? stripMachineAgentPreset(job.agent, jobMachine) : "";
    const agentDisplay = cleanAgent || (Array.isArray(job.argv) ? job.argv.join(" ") : "");
    this.formOpen = true;
    this.editingJobId = job.id;
    this.editingJob = job;
    this.scheduleForceDirty = false;
    this.formMachine = jobMachine;
    this.formInitialMachine = jobMachine;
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
    this.loadAgentCatalog(cx, jobMachine);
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
        { machine: this.formMachine, timeout: 24000 },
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
      const machine = normalizeMachineName(this.formMachine);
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
    const targetMachine = normalizeMachineName(this.formMachine);
    const initialMachine = normalizeMachineName(this.formInitialMachine);
    const schedule = String(this.scheduleInput.value?.() ?? "").trim();
    const prompt = String(this.promptInput.value?.() ?? "").trim();
    const name = String(this.nameInput.value?.() ?? "").trim();
    const agent = stripMachineAgentPreset(this.currentAgentKey(), targetMachine);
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
      const targetLabel = deviceLabel(targetMachine, isZh());
      const common = {
        schedule: schedule || extractInitialScheduleInput(this.editingJob) || "manual",
        prompt,
        kind: this.formKind,
        agent,
        name,
        cwd,
        model,
        effort,
        sessionMode: this.formSessionMode,
        continuity: this.formContinuity,
      };
      if (this.editingJobId && deviceKeyOf(targetMachine) !== deviceKeyOf(initialMachine)) {
        const paused = this.editingJob?.state === "paused" || this.editingJob?.enabled === false;
        const created = await this.runCron(
          buildCronCreateArgs({ ...common, paused, pausedReason: this.editingJob?.paused_reason || "" }),
          { machine: targetMachine },
        );
        await this.runCron(["rm", this.editingJobId], { machine: initialMachine });
        if (created?.id) this.setSelectedJob({ ...created, machine: targetMachine });
        toastInfo(
          tr(`Task migrated to ${targetLabel}`, `任务已迁移至 ${targetLabel}`),
          [formatTaskCode(created), created?.name || name || common.schedule].filter(Boolean).join(" "),
        );
      } else if (this.editingJobId) {
        const scheduleChanged = Boolean(schedule) && (
          !hasExistingSchedule ||
          this.scheduleForceDirty ||
          Boolean(this.scheduleAiResult) ||
          schedule !== this.editingInitialSchedule
        );
        await this.runCron(
          buildCronEditArgs({ ...common, jobId: this.editingJobId, schedule, scheduleChanged }),
          { machine: targetMachine },
        );
        toastInfo(tr("Task updated", "任务已更新"), `${name || this.editingJobId} · ${targetLabel}`);
      } else {
        const created = await this.runCron(buildCronCreateArgs(common), { machine: targetMachine });
        if (created?.id) this.setSelectedJob({ ...created, machine: targetMachine });
        toastInfo(
          tr("Task created", "已创建任务"),
          [formatTaskCode(created), created?.name || name || schedule, targetLabel].filter(Boolean).join(" · "),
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
    const jobMachine = jobMachineOf(job);
    const devLbl = deviceLabel(jobMachine, isZh());
    this.busyAction = `${action}:${job.id}`;
    this.error = null;
    cx?.notify?.();
    const taskCode = formatTaskCode(job);
    const label = [taskCode, job.name].filter(Boolean).join(" ") || job.id;
    const work = async (acx) => {
      try {
        if (action === "run") {
          await this.runCron(["run", job.id], { machine: jobMachine });
          toastInfo(tr(`Triggered ${label} on ${devLbl}`, `已在 ${devLbl} 触发 ${label}`));
        } else if (action === "run-current") {
          const curTarget = activeFocusedAgent();
          if (!curTarget) {
            throw new Error(tr("No active Agent focused", "当前未聚焦可用 Agent"));
          }
          const parsedTarget = splitMachineAddress(curTarget);
          const agentMachine = normalizeMachineName(parsedTarget.machine);
          if (agentMachine !== jobMachine) {
            throw new Error(
              tr(
                `Selected Agent (${curTarget}) is on ${deviceLabel(agentMachine, false)}, but task runs on ${deviceLabel(jobMachine, false)}`,
                `当前选中的 Agent (${curTarget}) 位于「${deviceLabel(agentMachine, true)}」，与任务运行设备「${devLbl}」不一致`,
              ),
            );
          }
          await this.runCron(["run", job.id, "--mode", "current", "--target", parsedTarget.local], { machine: jobMachine });
          toastInfo(
            tr(`Running ${label} in ${curTarget}`, `已在当前 Agent (${curTarget}) 中执行 ${label}`),
          );
        } else if (action === "run-new") {
          await this.runCron(["run", job.id, "--mode", "new"], { machine: jobMachine });
          toastInfo(tr(`Started ${label} in new Agent (${devLbl})`, `已在 ${devLbl} 新开 Agent 执行 ${label}`));
        } else if (action === "pause") {
          await this.runCron(["pause", job.id], { machine: jobMachine });
        } else if (action === "resume") {
          await this.runCron(["resume", job.id], { machine: jobMachine });
        } else if (action === "cancel") {
          await this.runCron(["cancel", job.id], { machine: jobMachine });
        } else if (action === "rm") {
          await this.runCron(["rm", job.id], { machine: jobMachine });
          if (this.selectedJobKey === jobIdentityKey(job) || this.selectedJobId === job.id) {
            this.setSelectedJob(null);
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

  closeAssociatedAgents(rawTargets, machine = null) {
    if (!Array.isArray(rawTargets) || rawTargets.length === 0) return [];
    const activeTargets = new Set(
      this.runs
        .filter((r) => r?.status === "running" && typeof r?.target === "string" && r.target.trim())
        .map((r) => qualifyTargetAddress(r.target, this.runMachineOf(r))),
    );
    const seen = new Set();
    const closed = [];
    for (const raw of rawTargets) {
      const qualified = qualifyTargetAddress(raw, machine);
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
    const machine = this.runMachineOf(runRecord);
    this.busyAction = `run-trash:${runRecord.run_id}`;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-trash", runRecord.run_id], { machine });
      this.runs = this.runs.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : this.trashedCount + 1;
      if (this.selectedRunId === runRecord.run_id) this.collapseRunOutput(null);
      this.closeAssociatedAgents(
        [...(runRecord.target ? [runRecord.target] : []), ...(Array.isArray(res?.closed_targets) ? res.closed_targets : [])],
        machine,
      );
      toastInfo(tr("Moved run to recycle bin", "已移入执行历史回收站"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
    const sel = this.selectedJob();
    const machine = sel ? jobMachineOf(sel) : (this.deviceFilter !== ALL_DEVICES_KEY ? deviceFromKey(this.deviceFilter) : null);
    const args = this.selectedJobId ? ["run-trash", "--job", this.selectedJobId] : ["run-trash", "--all"];
    const clearingTargets = this.runs
      .filter((r) => r.status !== "running" && (!this.selectedJobId || r.job_id === this.selectedJobId))
      .map((r) => qualifyTargetAddress(r.target, this.runMachineOf(r)))
      .filter(Boolean);
    this.busyAction = "run-trash:batch";
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args, { machine });
      const count = Number(res?.count ?? 0);
      this.runs = this.runs.filter((r) => r.status === "running");
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : this.trashedCount + count;
      if (this.selectedRunId && !this.runs.some((r) => r.run_id === this.selectedRunId)) this.collapseRunOutput(null);
      this.closeAssociatedAgents(
        [...clearingTargets, ...(Array.isArray(res?.closed_targets) ? res.closed_targets : [])],
        machine,
      );
      if (count > 0) {
        toastInfo(
          tr(`Moved ${count} run(s) to recycle bin`, `已将 ${count} 条执行历史移入回收站`),
          tr("Open the recycle bin to inspect or restore.", "可在回收站中查看、恢复或彻底删除。"),
        );
      }
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
    const machine = this.runMachineOf(runRecord);
    this.busyAction = `run-restore:${runRecord.run_id}`;
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-restore", runRecord.run_id], { machine });
      this.trashedRuns = this.trashedRuns.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : Math.max(0, this.trashedCount - 1);
      if (this.selectedRunId === runRecord.run_id) this.collapseRunOutput(null);
      toastInfo(tr("Run restored", "已恢复执行记录"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
    const sel = this.selectedJob();
    const machine = sel ? jobMachineOf(sel) : (this.deviceFilter !== ALL_DEVICES_KEY ? deviceFromKey(this.deviceFilter) : null);
    const args = this.selectedJobId ? ["run-restore", "--job", this.selectedJobId] : ["run-restore", "--all"];
    this.busyAction = "run-restore:batch";
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args, { machine });
      const count = Number(res?.count ?? 0);
      this.trashedRuns = [];
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : 0;
      this.selectedRunId = null;
      this.outputContent = "";
      if (this.trashedCount === 0) this.runsViewMode = "active";
      if (count > 0) toastInfo(tr(`Restored ${count} run(s)`, `已恢复 ${count} 条执行记录`));
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
    const machine = this.runMachineOf(runRecord);
    this.busyAction = `run-purge:${runRecord.run_id}`;
    this.confirmPurgeRunId = null;
    this.confirmEmptyTrash = false;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(["run-purge", runRecord.run_id], { machine });
      this.trashedRuns = this.trashedRuns.filter((r) => r.run_id !== runRecord.run_id);
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : Math.max(0, this.trashedCount - 1);
      if (this.selectedRunId === runRecord.run_id) this.collapseRunOutput(null);
      this.closeAssociatedAgents(
        [...(runRecord.target ? [runRecord.target] : []), ...(Array.isArray(res?.closed_targets) ? res.closed_targets : [])],
        machine,
      );
      toastInfo(tr("Permanently deleted run & output", "已彻底删除执行记录与输出"), runRecord.run_id);
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
    const sel = this.selectedJob();
    const machine = sel ? jobMachineOf(sel) : (this.deviceFilter !== ALL_DEVICES_KEY ? deviceFromKey(this.deviceFilter) : null);
    const args = this.selectedJobId ? ["runs-empty-trash", "--job", this.selectedJobId] : ["runs-empty-trash"];
    const emptyingTargets = this.trashedRuns
      .filter((r) => !this.selectedJobId || r.job_id === this.selectedJobId)
      .map((r) => qualifyTargetAddress(r.target, this.runMachineOf(r)))
      .filter(Boolean);
    this.busyAction = "runs-empty-trash";
    this.confirmEmptyTrash = false;
    this.confirmPurgeRunId = null;
    this.error = null;
    cx?.notify?.();
    try {
      const res = await this.runCron(args, { machine });
      const count = Number(res?.count ?? 0);
      this.trashedRuns = [];
      this.trashedCount = typeof res?.trashed_count === "number" ? res.trashed_count : 0;
      this.selectedRunId = null;
      this.outputContent = "";
      this.closeAssociatedAgents(
        [...emptyingTargets, ...(Array.isArray(res?.closed_targets) ? res.closed_targets : [])],
        machine,
      );
      toastInfo(
        tr("Recycle bin emptied", "已清空执行历史回收站"),
        count > 0 ? tr(`Permanently deleted ${count} run(s)`, `已彻底删除 ${count} 条执行记录与归档输出`) : "",
      );
      this.busyAction = null;
      if (typeof checking !== "function" || !checking()) this.refresh(cx, true);
      else cx?.notify?.();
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
        renderFormDevicePicker(
          { div, svg, h_flex, v_flex },
          {
            devices: this.allDevices(),
            selectedMachine: this.formMachine,
            initialMachine: this.formInitialMachine,
            editing: Boolean(this.editingJobId),
            theme: t,
            accent,
            isZh: zh,
            tr,
            withAlpha,
            onSelect: (m, cx) => this.selectFormDevice(m, cx),
          },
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
                        aiRes.nextRunAt ? `${tr("Next", "下次")}: ${formatDateTime(aiRes.nextRunAt)}` : null,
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

  toggleWorkspaceGroup(key, cx) {
    this.foldedGroups.has(key) ? this.foldedGroups.delete(key) : this.foldedGroups.add(key);
    cx?.notify?.();
  }

  renderJobRow(job, t) {
    const zh = isZh();
    const accent = t.accent ?? "#5b8def";
    const selected = this.selectedJobKey
      ? this.selectedJobKey === jobIdentityKey(job)
      : this.selectedJobId === job.id;
    const isManual = job.schedule?.kind === "manual";
    const effectiveState = job.running
      ? "running"
      : isManual && job.state === "scheduled"
        ? "manual"
        : job.state;
    const dotColor = statusColor(effectiveState, t);
    const taskCode = formatTaskCode(job);
    const copyCode = formatCopyTaskCode(job) || taskCode;
    const curAgentTarget = activeFocusedAgent();
    const jobMachine = jobMachineOf(job);
    const multiDevice = this.allDevices().length > 1;
    const agentLabel = (job.agent ? stripMachineAgentPreset(job.agent, jobMachine) : "")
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
        this.setSelectedJob(job);
        this.collapseRunOutput(null);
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
                    `Click to copy ${copyCode} (invoke in any Agent via /task ${copyCode} or mention ${copyCode})`,
                    `点击复制任务编号 ${copyCode}（可在 Agent 中输入 /task ${copyCode} 或直接提及 ${copyCode} 执行）`,
                  ),
                )
                .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                .on_click((_e, cx) => {
                  cx.stop_propagation();
                  try { cx?.write_to_clipboard?.(copyCode); } catch {}
                  toastInfo(
                    tr(`Copied ${copyCode}`, `已复制任务编号 ${copyCode}`),
                    tr(`Use /task ${copyCode} or mention ${copyCode} in any Agent`, `可在 Agent 中输入 /task ${copyCode} 或直接提及 ${copyCode}`),
                  );
                })
                .child(taskCode),
            ),
          )
          .child(div().flex_1().min_w(0).truncate().font_medium().text_size(12.5).text_color(t.foreground).child(job.name || job.id))
          .when(multiDevice, (el) =>
            el.child(renderDeviceBadge({ div, svg, h_flex }, { machine: jobMachine, isZh: zh, theme: t, withAlpha })),
          )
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
            const qualifiedTarget = qualifyTargetAddress(targetAddr, jobMachine) || targetAddr;
            return el.child(
              actionBtn(`cron-focus-${job.id}`, `${tr("Inspect", "查看")} ${targetAddr}`, () => {
                run("agent.focus", { terminal: qualifiedTarget });
              }),
            );
          }),
      );
  }

  renderRunsPane(t) {
    return renderRunsPaneView(
      { div, svg, v_flex, h_flex, TextView },
      { panel: this, theme: t, isZh: isZh(), tr, badgeLabel, formatDuration },
    );
  }

  render(cx) {
    this.consumePendingDraft(cx);
    const t = theme();
    const accent = t.accent ?? "#5b8def";
    const zh = isZh();
    const devices = this.allDevices();
    const multiDevice = devices.length > 1;
    const visJobs = this.visibleJobs();
    const runningCount = visJobs.filter((j) => j.running).length || (this.deviceFilter === ALL_DEVICES_KEY ? (this.status?.running_jobs ?? 0) : 0);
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
          .children(renderGroupedJobsList({ div, svg, v_flex, h_flex }, {
            jobs: visJobs,
            spaces: spaces(),
            spaceColors: shared("space.colors") ?? {},
            foldedGroups: this.foldedGroups,
            onToggleGroup: this.toggleWorkspaceGroup.bind(this),
            renderJobRow: this.renderJobRow.bind(this),
            showDeviceBadge: multiDevice,
            theme: t,
            isZh: zh,
            tr,
          }))
          .when(visJobs.length === 0, (el) =>
            el.child(
              div()
                .p(16)
                .text_size(12)
                .text_color(t.muted)
                .whitespace_normal()
                .child(
                  this.loading
                    ? tr("Loading tasks…", "正在加载任务…")
                    : this.deviceFilter !== ALL_DEVICES_KEY
                      ? tr(
                          `No tasks on ${deviceLabel(deviceFromKey(this.deviceFilter), false)}. Click '+ New' to create one on this device.`,
                          `「${deviceLabel(deviceFromKey(this.deviceFilter), true)}」上暂无任务。点击「+ 新建」在此设备上创建任务。`,
                        )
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
                    ? tr(`${visJobs.length} tasks`, `${visJobs.length} 个任务`)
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
      .when(multiDevice, (el) =>
        el.child(
          renderDeviceFilterBar(
            { div, svg, h_flex },
            {
              devices,
              activeKey: this.deviceFilter,
              totalCount: this.jobs.length,
              theme: t,
              accent,
              isZh: zh,
              tr,
              withAlpha,
              onSelect: (key, cx) => this.setDeviceFilter(key, cx),
            },
          ),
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
