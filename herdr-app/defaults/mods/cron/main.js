import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, v_resizable, resizable_panel, InputState, Input, TextareaState, Textarea, Scrollbar } from "gpui-base";
import { spaces, focused, theme, settings, h2, checking, run, notify } from "herdr";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const SCHEDULE_PRESETS = [
  { label: "5m", value: "every 5m" },
  { label: "1h", value: "every 1h" },
  { label: "09:00", value: "0 9 * * *" },
  { label: "Workdays 9am", zh: "工作日 9点", value: "weekdays at 9am" },
  { label: "In 10m", zh: "10分钟后", value: "in 10m" },
];

const AGENT_PRESETS = ["claude", "codex", "agy", "zcode", "hermes", "opencode", "cursor", "kimi"];
const POLL_INTERVAL_MS = 5000;
const MAX_OUTPUT_CHARS = 24000;
const MIN_TOP_HEIGHT = 110;
const MAX_TOP_HEIGHT = 680;
const DEFAULT_TOP_HEIGHT = 260;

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
    this.formSessionMode = "ephemeral"; // "ephemeral" | "keep" | "reuse"
    this.formContinuity = false;

    this.nameInput = InputState.new({ placeholder: tr("Job name (optional)", "任务名称（可选）") });
    this.scheduleInput = InputState.new({
      placeholder: tr("e.g. every 30m, 0 9 * * *, weekdays 9am, in 10m", "如 every 30m、0 9 * * *、weekdays 9am、in 10m"),
    });
    this.agentInput = InputState.new({
      placeholder: tr("Preset or command (claude, codex, agy...)", "预设或命令（claude、codex、agy...）"),
    });
    this.cwdInput = InputState.new({ placeholder: tr("Working directory", "工作目录") });
    this.modelInput = InputState.new({ placeholder: tr("Model override (optional)", "模型覆盖（可选）") });
    this.promptInput = TextareaState.new({
      placeholder: tr("Task prompt sent to the scheduled agent...", "定时发送给 Agent 的任务指令..."),
    });
    this.promptInput.set_auto_grow?.(2, 5);

    for (const inp of [this.nameInput, this.scheduleInput, this.agentInput, this.cwdInput, this.modelInput, this.promptInput]) {
      inp.on?.("change", (_e, c) => c?.notify?.());
    }

    if (typeof checking !== "function" || !checking()) {
      this.refresh(cx, false);
      cx?.timer?.every?.(POLL_INTERVAL_MS, (c) => {
        if (!this.formOpen) this.refresh(c, true);
      });
    }
  }

  async runCron(args) {
    const { machine } = activeSpaceContext();
    const full = ["cron", ...args];
    if (machine) full.push("--on", machine);
    full.push("--json");
    const res = await h2(full, { timeout: 30000 });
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

  openCreateForm(cx) {
    const { folder } = activeSpaceContext();
    this.formOpen = true;
    this.editingJobId = null;
    this.formKind = "acp";
    this.formAgent = "claude";
    this.formSessionMode = "ephemeral";
    this.formContinuity = false;
    this.nameInput.set_value("");
    this.scheduleInput.set_value("every 1h");
    this.agentInput.set_value("claude");
    this.cwdInput.set_value(folder || "");
    this.promptInput.set_value("");
    this.modelInput.set_value("");
    this.error = null;
    cx?.notify?.();
  }

  openEditForm(job, cx) {
    this.formOpen = true;
    this.editingJobId = job.id;
    this.formKind = job.kind || "acp";
    this.formAgent = job.agent || "";
    this.formSessionMode = job.reuse_session ? "reuse" : job.keep_session ? "keep" : "ephemeral";
    this.formContinuity = Boolean(job.continuity);
    this.nameInput.set_value(job.name || "");
    this.scheduleInput.set_value(job.schedule?.expr || job.schedule?.display || "");
    this.agentInput.set_value(job.agent || (Array.isArray(job.argv) ? job.argv.join(" ") : ""));
    this.cwdInput.set_value(job.cwd || "");
    this.promptInput.set_value(job.prompt || "");
    this.modelInput.set_value(job.model || "");
    this.error = null;
    cx?.notify?.();
  }

  async performSubmit() {
    const schedule = String(this.scheduleInput.value?.() ?? "").trim();
    const prompt = String(this.promptInput.value?.() ?? "").trim();
    const name = String(this.nameInput.value?.() ?? "").trim();
    const agent = String(this.agentInput.value?.() ?? this.formAgent ?? "").trim();
    const cwd = String(this.cwdInput.value?.() ?? "").trim();
    const model = String(this.modelInput.value?.() ?? "").trim();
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
          "--keep-session", String(this.formSessionMode === "keep"),
          "--reuse-session", String(this.formSessionMode === "reuse"),
          "--continuity", String(this.formContinuity),
        ];
        if (name) args.push("--name", name);
        if (cwd) args.push("--cwd", cwd);
        if (model) args.push("--model", model);
        await this.runCron(args);
        toastInfo(tr("Scheduled job updated", "定时任务已更新"), name || this.editingJobId);
      } else {
        const args = ["create", schedule];
        if (prompt) args.push(prompt);
        args.push("--kind", this.formKind, "--agent", agent);
        if (name) args.push("--name", name);
        if (cwd) args.push("--cwd", cwd);
        if (model) args.push("--model", model);
        if (this.formSessionMode === "keep") args.push("--keep-session");
        if (this.formSessionMode === "reuse") args.push("--reuse-session");
        if (this.formContinuity) args.push("--continuity");
        const created = await this.runCron(args);
        if (created?.id) this.selectedJobId = created.id;
        toastInfo(tr("Scheduled job created", "已创建定时任务"), created?.name || name || schedule);
      }
      this.formOpen = false;
      this.editingJobId = null;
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

  renderForm(t) {
    const accent = t.accent ?? "#5b8def";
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
        .bg(active ? (t.selection ?? t.hover) : t.background)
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

    const curAgent = String(this.agentInput.value?.() ?? "").trim();
    const curSchedule = String(this.scheduleInput.value?.() ?? "").trim();

    return v_flex()
      .id("cron-form")
      .flex_none()
      .w_full()
      .p(10)
      .gap(8)
      .bg(t.raised)
      .border_b(1)
      .border_color(t.border)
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
                AGENT_PRESETS.map((preset) =>
                  chip(`cron-agent-${preset}`, preset, curAgent === preset, (_e, cx) => {
                    this.formAgent = preset;
                    this.agentInput.set_value(preset);
                    cx.notify();
                  }),
                ),
              ),
          )
          .child(inputBox("cron-input-agent", this.agentInput)),
      )
      .child(
        v_flex()
          .gap(4)
          .child(fieldLabel(tr("Schedule", "调度计划")))
          .child(
            h_flex()
              .gap(4)
              .flex_wrap()
              .children(
                SCHEDULE_PRESETS.map((p, idx) =>
                  chip(
                    `cron-sched-${idx}`,
                    isZh() && p.zh ? p.zh : p.label,
                    curSchedule === p.value,
                    (_e, cx) => {
                      this.scheduleInput.set_value(p.value);
                      cx.notify();
                    },
                  ),
                ),
              ),
          )
          .child(inputBox("cron-input-schedule", this.scheduleInput)),
      )
      .child(
        h_flex()
          .gap(6)
          .child(v_flex().flex_1().min_w(0).gap(3).child(fieldLabel(tr("Name", "名称"))).child(inputBox("cron-input-name", this.nameInput)))
          .child(v_flex().flex_1().min_w(0).gap(3).child(fieldLabel(tr("Model", "模型"))).child(inputBox("cron-input-model", this.modelInput))),
      )
      .child(
        v_flex()
          .gap(3)
          .child(fieldLabel(tr("Working Directory", "工作目录")))
          .child(inputBox("cron-input-cwd", this.cwdInput)),
      )
      .child(
        v_flex()
          .gap(3)
          .child(fieldLabel(tr("Prompt", "任务指令")))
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
  }

  renderJobRow(job, t) {
    const selected = this.selectedJobId === job.id;
    const effectiveState = job.running ? "running" : job.state;
    const dotColor = statusColor(effectiveState, t);
    const agentLabel = job.agent || (Array.isArray(job.argv) && job.argv[0]) || job.target || "shell";
    const planeTag = `${String(job.kind || "acp").toUpperCase()}:${agentLabel}`;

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
