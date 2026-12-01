import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, v_resizable, resizable_panel, InputState, Input, TextareaState, Textarea, Scrollbar } from "gpui-base";
import { spaces, focused, theme, settings, h2, checking, run, notify, shared, setShared } from "herdr";
import {
  AGENT_CATALOG_KEY,
  CRON_AGENT_PRESETS,
  SCHEDULE_PRESETS,
  effortLabels,
  normalizeAgentCatalog,
  catalogForPreset,
  previewScheduleInput,
  buildCronPromptContext,
} from "./model.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const POLL_INTERVAL_MS = 5000;
const MAX_OUTPUT_CHARS = 24000;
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

function formatShortTime(iso) {
  if (!iso || typeof iso !== "string") return "-";
  return iso.replace("T", " ").slice(0, 16);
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
    this.status = null;
    this.selectedJobId = null;
    this.selectedRunId = null;
    this.outputContent = "";
    this.loading = false;
    this.loadingOutput = false;
    this.busyAction = null;
    this.error = null;
    this.showAll = true;
    this.topHeight = DEFAULT_TOP_HEIGHT;
    this.refreshSeq = 0;
    this.runsSeq = 0;
    this.outputSeq = 0;

    // Create / Edit inline form state (created once in init(), never inside render()).
    this.formOpen = false;
    this.editingJobId = null;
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

    this.nameInput = InputState.new({ placeholder: tr("Job name (optional)", "任务名称（可选）") });
    this.scheduleInput = InputState.new({
      placeholder: tr(
        "Natural language or cron, e.g. weekdays at 9am, every 30m, tomorrow 10am, 0 9 * * *",
        "支持自然语言或 Cron，如 每天早上9点、工作日 9:30、每30分钟、明天10点、0 9 * * *",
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
      placeholder: tr("Task prompt sent to the scheduled agent...", "定时发送给 Agent 的任务指令..."),
    });
    this.promptInput.set_auto_grow?.(2, 5);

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
    if (typeof cx?.spawn === "function") cx.spawn(work);
    else work(cx);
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

  async fetchRunsData(silent = false) {
    const seq = ++this.runsSeq;
    const args = ["runs", "--limit", "30"];
    if (this.selectedJobId) args.push(this.selectedJobId);
    try {
      const res = await this.runCron(args);
      if (seq !== this.runsSeq) return;
      this.runs = Array.isArray(res?.runs) ? res.runs : [];
      if (this.selectedRunId && !this.runs.some((r) => r.run_id === this.selectedRunId)) {
        this.selectedRunId = this.runs[0]?.run_id ?? null;
        this.outputContent = "";
      } else if (!this.selectedRunId && this.runs.length > 0) {
        this.selectedRunId = this.runs[0].run_id;
      }
      if (this.selectedRunId) {
        const curRun = this.runs.find((r) => r.run_id === this.selectedRunId);
        if (curRun?.output_path && (!silent || !this.outputContent)) {
          await this.fetchOutputData(this.selectedRunId);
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
      const raw = String(res?.content || "");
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
    if (typeof cx?.spawn === "function") cx.spawn(work);
    else work(cx);
  }

  loadRuns(cx, silent = false) {
    if (typeof checking === "function" && checking()) return;
    const work = async (acx) => {
      await this.fetchRunsData(silent);
      acx?.notify?.();
    };
    if (typeof cx?.spawn === "function") cx.spawn(work);
    else work(cx);
  }

  loadOutput(runId, cx) {
    if (!runId || (typeof checking === "function" && checking())) return;
    this.loadingOutput = true;
    cx?.notify?.();
    const work = async (acx) => {
      await this.fetchOutputData(runId);
      acx?.notify?.();
    };
    if (typeof cx?.spawn === "function") cx.spawn(work);
    else work(cx);
  }

  resetFormAiState() {
    this.optimizingSchedule = false;
    this.scheduleUndoText = null;
    this.scheduleAiResult = null;
    this.optimizingPrompt = false;
    this.promptUndoText = null;
    this.promptOptimizeSummary = null;
  }

  openCreateForm(cx) {
    const { folder } = activeSpaceContext();
    this.formOpen = true;
    this.editingJobId = null;
    this.formKind = "acp";
    this.formAgent = "claude";
    this.formModel = "";
    this.formEffort = "";
    this.modelPickerOpen = false;
    this.formSessionMode = "ephemeral";
    this.formContinuity = false;
    this.resetFormAiState();
    this.nameInput.set_value("");
    this.scheduleInput.set_value(isZh() ? "每小时" : "every 1h");
    this.agentInput.set_value("claude");
    this.customModelInput.set_value("");
    this.cwdInput.set_value(folder || "");
    this.promptInput.set_value("");
    this.error = null;
    this.loadAgentCatalog(cx);
    cx?.notify?.();
  }

  openEditForm(job, cx) {
    this.formOpen = true;
    this.editingJobId = job.id;
    this.formKind = job.kind || "acp";
    this.formAgent = job.agent || "";
    this.formModel = job.model || "";
    this.formEffort = String(job.effort || "").trim().toLowerCase();
    this.modelPickerOpen = false;
    this.formSessionMode = job.reuse_session ? "reuse" : job.keep_session ? "keep" : "ephemeral";
    this.formContinuity = Boolean(job.continuity);
    this.resetFormAiState();
    this.nameInput.set_value(job.name || "");
    const schedValue = job.schedule?.kind === "once"
      ? (job.schedule?.run_at || job.schedule?.display || "")
      : (job.schedule?.display || job.schedule?.expr || "");
    this.scheduleInput.set_value(schedValue);
    this.agentInput.set_value(job.agent || (Array.isArray(job.argv) ? job.argv.join(" ") : ""));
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
    const schedule = String(this.scheduleInput.value?.() ?? "").trim();
    const prompt = String(this.promptInput.value?.() ?? "").trim();
    const name = String(this.nameInput.value?.() ?? "").trim();
    const agent = this.currentAgentKey();
    const cwd = String(this.cwdInput.value?.() ?? "").trim();
    const model = String(this.formModel ?? "").trim();
    const effort = String(this.formEffort ?? "").trim();
    if (!schedule) {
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
          "--schedule", schedule,
          "--prompt", prompt,
          "--kind", this.formKind,
          "--agent", agent,
          "--model", model,
          "--effort", effort,
          "--keep-session", String(this.formSessionMode === "keep"),
          "--reuse-session", String(this.formSessionMode === "reuse"),
          "--continuity", String(this.formContinuity),
        ];
        if (name) args.push("--name", name);
        if (cwd) args.push("--cwd", cwd);
        await this.runCron(args);
        toastInfo(tr("Scheduled job updated", "定时任务已更新"), name || this.editingJobId);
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
        toastInfo(tr("Scheduled job created", "已创建定时任务"), created?.name || name || schedule);
      }
      this.formOpen = false;
      this.editingJobId = null;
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
    const work = async (acx) => {
      try {
        if (action === "run") {
          await this.runCron(["run", job.id]);
          toastInfo(tr(`Triggered ${job.name}`, `已触发 ${job.name}`));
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
    if (typeof cx?.spawn === "function") cx.spawn(work);
    else work(cx);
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
    const schedPreview = previewScheduleInput(curSchedule, zh);
    const canOptimizeSchedule = Boolean(curSchedule) && !this.optimizingSchedule && !this.busyAction;
    const canOptimizePrompt = Boolean(curPrompt) && !this.optimizingPrompt && !this.busyAction;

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
              .child(this.editingJobId ? tr("Edit Scheduled Job", "编辑定时任务") : tr("New Scheduled Job", "新建定时任务")),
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
      // Schedule plan (natural language + cron + guidance + AI optimize)
      .child(
        v_flex()
          .gap(4)
          .child(
            h_flex()
              .items_center()
              .justify_between()
              .gap(6)
              .child(fieldLabel(tr("Schedule (Natural Language or Cron)", "调度计划（支持自然语言或 Cron）")))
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
                      this.applyScheduleText(presetVal);
                      cx.notify();
                    },
                  );
                }),
              ),
          )
          .child(inputBox("cron-input-schedule", this.scheduleInput))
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
                      "Tip: Describe schedules in natural language (e.g. \"every day at 9am\", \"weekdays 9am-6pm every 2h\", \"mon, wed, fri 14:30\", \"tomorrow at 10am\", \"in 30m\") or 5-field cron (\"0 9 * * 1-5\").",
                      "提示：可直接用自然语言描述调度计划（如「每天早上9点」「工作日 9:00-18:00 每2小时」「每周一、三、五 14:30」「每月1号9点」「10分钟后」「明天上午10点」）或标准 Cron（0 9 * * 1-5）。",
                    ),
                  ),
              )
              .when(schedPreview.status !== "empty" && !this.scheduleAiResult, (pvEl) =>
                pvEl.child(
                  div()
                    .id("cron-schedule-preview")
                    .text_size(10.5)
                    .text_color(
                      schedPreview.status === "recognized"
                        ? (t.success ?? "#4ec95f")
                        : PURPLE,
                    )
                    .whitespace_normal()
                    .child(
                      schedPreview.status === "recognized"
                        ? `✓ ${schedPreview.label}`
                        : `✨ ${schedPreview.label}`,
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
          .gap(4)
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
              .min_h(54)
              .w_full()
              .px(8)
              .py(6)
              .rounded(6)
              .bg(t.background)
              .border_1()
              .border_color(t.border)
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .child(Textarea.new(this.promptInput).size_full().text_size(12).text_color(t.foreground)),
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
                    : tr("Create Job", "创建定时任务"),
              ),
          ),
      );

    return div()
      .id("cron-form")
      .relative()
      .flex_none()
      .w_full()
      .max_h(480)
      .bg(t.raised)
      .border_b(1)
      .border_color(t.border)
      .child(
        div()
          .id("cron-form-scroll")
          .w_full()
          .max_h(480)
          .overflow_y_scrollbar()
          .child(formContent),
      )
      .child(Scrollbar.vertical("cron-form-scroll").absolute().inset_0());
  }

  renderJobRow(job, t) {
    const selected = this.selectedJobId === job.id;
    const effectiveState = job.running ? "running" : job.state;
    const dotColor = statusColor(effectiveState, t);
    const agentLabel = job.agent || (Array.isArray(job.argv) && job.argv[0]) || job.target || "shell";
    const planeTag = `${String(job.kind || "acp").toUpperCase()}:${agentLabel}`;
    const effLabels = effortLabels(isZh());
    const modelTag = job.model || job.effort
      ? [
          job.model || null,
          job.effort ? (effLabels[String(job.effort).toLowerCase()] ?? job.effort) : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : null;

    const actionBtn = (id, label, onClick, danger = false) =>
      div()
        .id(id)
        .px(6)
        .py(2)
        .rounded(4)
        .text_size(10.5)
        .text_color(danger ? (t.danger ?? "#e5534b") : t.muted)
        .bg(t.background)
        .border_1()
        .border_color(t.border)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(danger ? (t.danger ?? "#e5534b") : t.foreground))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onClick(cx);
        })
        .child(label);

    return v_flex()
      .id(`cron-job-${job.id}`)
      .w_full()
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
        this.selectedRunId = null;
        this.outputContent = "";
        this.loadRuns(cx, false);
        cx.notify();
      })
      .child(
        h_flex()
          .items_center()
          .gap(6)
          .min_w(0)
          .child(div().size(7).rounded_full().flex_none().bg(dotColor))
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
          .items_center()
          .gap(8)
          .text_size(11)
          .text_color(t.muted)
          .child(div().flex_none().child(job.schedule?.display || "?"))
          .when(Boolean(job.schedule?.expr && job.schedule?.expr !== job.schedule?.display), (el) =>
            el.child(div().flex_none().text_size(10).text_color(t.dim ?? t.muted).child(`(${job.schedule.expr})`)),
          )
          .child(div().flex_1().min_w(0).truncate().child(`${tr("Next", "下次")}: ${formatShortTime(job.next_run_at)}`))
          .when(Boolean(job.last_status), (el) =>
            el.child(div().flex_none().text_color(statusColor(job.last_status, t)).child(`${tr("Last", "上次")}: ${badgeLabel(job.last_status)}`)),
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
            el.child(actionBtn(`cron-run-${job.id}`, tr("Run Now", "立即执行"), (cx) => this.actOnJob("run", job, cx))),
          )
          .when(Boolean(job.running), (el) =>
            el.child(actionBtn(`cron-cancel-${job.id}`, tr("Stop Run", "停止本次"), (cx) => this.actOnJob("cancel", job, cx), true)),
          )
          .when(job.state === "paused" || !job.enabled, (el) =>
            el.child(actionBtn(`cron-resume-${job.id}`, tr("Resume", "恢复"), (cx) => this.actOnJob("resume", job, cx))),
          )
          .when(job.enabled && job.state === "scheduled", (el) =>
            el.child(actionBtn(`cron-pause-${job.id}`, tr("Pause", "暂停"), (cx) => this.actOnJob("pause", job, cx))),
          )
          .child(actionBtn(`cron-edit-${job.id}`, tr("Edit", "编辑"), (cx) => this.openEditForm(job, cx)))
          .child(actionBtn(`cron-rm-${job.id}`, tr("Delete", "删除"), (cx) => this.actOnJob("rm", job, cx), true))
          .when(Boolean(job.active_target || job.warm_target), (el) => {
            const targetAddr = job.active_target || job.warm_target;
            return el.child(
              actionBtn(`cron-focus-${job.id}`, `${tr("Inspect", "查看")} ${targetAddr}`, () => {
                run("agent.focus", { terminal: targetAddr });
              }),
            );
          }),
      );
  }

  render() {
    const t = theme();
    const accent = t.accent ?? "#5b8def";
    const runningCount = this.status?.running_jobs ?? this.jobs.filter((j) => j.running).length;
    const schedOk = this.status?.scheduler_running !== false;

    const jobsPane = div()
      .id("cron-jobs-pane")
      .relative()
      .size_full()
      .min_h(0)
      .child(
        v_flex()
          .id("cron-jobs-list")
          .size_full()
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
                    ? tr("Loading scheduled jobs…", "正在加载定时任务…")
                    : tr("No scheduled jobs yet. Click '+ New' to schedule an ACP or CLI agent task.", "暂无定时任务。点击「+ 新建」为 ACP 或 CLI Agent 添加定时调度。"),
                ),
            ),
          ),
      )
      .child(Scrollbar.vertical("cron-jobs-list").absolute().inset_0());

    const runsPane = v_flex()
      .id("cron-runs-pane")
      .size_full()
      .min_h(0)
      .bg(t.background)
      .child(
        h_flex()
          .flex_none()
          .h(28)
          .px(10)
          .items_center()
          .justify_between()
          .bg(t.raised)
          .border_b(1)
          .border_color(t.border)
          .child(div().text_size(11.5).font_medium().text_color(t.muted).child(tr("Run History & Output", "执行历史与输出")))
          .child(div().text_size(11).text_color(t.dim ?? t.muted).child(`${this.runs.length}`)),
      )
      .child(
        div()
          .relative()
          .flex_1()
          .min_h(0)
          .child(
            v_flex()
              .id("cron-runs-scroll")
              .size_full()
              .overflow_y_scrollbar()
              .children(
                this.runs.map((r) => {
                  const isSel = this.selectedRunId === r.run_id;
                  const c = statusColor(r.status, t);
                  return v_flex()
                    .id(`cron-run-row-${r.run_id}`)
                    .w_full()
                    .px(10)
                    .py(6)
                    .gap(2)
                    .border_b(1)
                    .border_color(t.border)
                    .bg(isSel ? (t.selection ?? t.hover) : t.background)
                    .cursor_pointer()
                    .on_click((_e, cx) => {
                      this.selectedRunId = r.run_id;
                      this.loadOutput(r.run_id, cx);
                    })
                    .child(
                      h_flex()
                        .items_center()
                        .gap(6)
                        .text_size(11.5)
                        .child(div().size(6).rounded_full().flex_none().bg(c))
                        .child(div().font_medium().text_color(c).child(badgeLabel(r.status)))
                        .child(div().text_color(t.muted).child(r.trigger || ""))
                        .when(Boolean(r.target), (el) => el.child(div().text_color(t.muted).child(`[${r.target}]`)))
                        .child(div().flex_1().min_w(0).truncate().text_color(t.dim ?? t.muted).child(formatShortTime(r.started_at)))
                        .when(typeof r.duration_ms === "number", (el) => el.child(div().text_color(t.dim ?? t.muted).child(formatDuration(r.duration_ms)))),
                    )
                    .when(Boolean(r.error || r.output_preview), (el) =>
                      el.child(
                        div()
                          .w_full()
                          .truncate()
                          .text_size(11)
                          .text_color(r.error ? (t.danger ?? "#e5534b") : t.muted)
                          .child(String(r.error || r.output_preview).replace(/\s+/g, " ")),
                      ),
                    );
                }),
              )
              .when(Boolean(this.outputContent || this.loadingOutput), (el) =>
                el.child(
                  v_flex()
                    .id("cron-output-viewer")
                    .w_full()
                    .p(10)
                    .gap(4)
                    .bg(t.raised)
                    .child(div().text_size(11).font_medium().text_color(t.muted).child(tr("Archived Output", "归档输出")))
                    .child(
                      div()
                        .w_full()
                        .text_size(11.5)
                        .text_color(t.foreground)
                        .whitespace_normal()
                        .child(this.loadingOutput ? tr("Loading output…", "正在加载输出…") : this.outputContent),
                    ),
                ),
              )
              .when(this.runs.length === 0, (el) =>
                el.child(
                  div()
                    .p(14)
                    .text_size(12)
                    .text_color(t.dim ?? t.muted)
                    .child(tr("No runs recorded yet", "暂无执行记录")),
                ),
              ),
          )
          .child(Scrollbar.vertical("cron-runs-scroll").absolute().inset_0()),
      );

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
          .child(div().font_semibold().text_size(13).text_color(t.foreground).child(tr("Cron", "定时任务")))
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
                    ? tr(`${this.jobs.length} jobs`, `${this.jobs.length} 个任务`)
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
      .when(this.formOpen, (el) => el.child(this.renderForm(t)))
      .child(
        v_resizable("cron-split")
          .flex_1()
          .min_h(0)
          .w_full()
          .on_resize((sizes) => {
            if (Array.isArray(sizes) && typeof sizes[0] === "number") {
              this.topHeight = Math.max(MIN_TOP_HEIGHT, Math.min(MAX_TOP_HEIGHT, Math.round(sizes[0])));
            }
          })
          .child(resizable_panel().size(this.topHeight).size_range(MIN_TOP_HEIGHT, MAX_TOP_HEIGHT).child(jobsPane))
          .child(resizable_panel().size_range(MIN_TOP_HEIGHT).child(runsPane)),
      );
  }
}
