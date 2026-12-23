// 1-to-1 Master / Sub-Agent (Pair Mode) binding and management dialog.
// Main agent is a CLI terminal (t*); sub-agent runs as a background CLI PTY (t*).
// Optional reviewer access settings live in reviewer_ui.js.
// Props: { overlay, main }.

import { taskUi } from "./task_ui.js";
import { manualPairHint, isPairMainCapable, resolvePairUiState, classifyPairIsolationError } from "@herdr/shared/pair.js";
import { renderPairIsolationCard, bindFailureState } from "./error_card.js";

// `typeof` keeps these resolvable even when a test harness strips imports and injects no stub:
// the dialog then falls back to the plain error banner instead of throwing on render.
const classifyIssue = typeof classifyPairIsolationError === "function" ? classifyPairIsolationError : () => null;
const renderIsolationCard = typeof renderPairIsolationCard === "function" ? renderPairIsolationCard : () => null;
const bindFailure = typeof bindFailureState === "function"
  ? bindFailureState
  : (e) => {
    const msg = String(e?.message || e || "");
    const hint = String(e?.hint || "").trim();
    return { issue: null, message: hint && !msg.includes(hint) ? `${msg}\n${hint}` : msg, toast: null };
  };
import { renderRollbackPreview } from "./rollback_ui.js";
import { buildSubBindArgs, renderSubConfigFields } from "./form_ui.js";
import { renderWorktreeAlerts } from "./worktrees_ui.js";
import { renderTimelineSection, resetReplyDraftForRefresh } from "./timeline_ui.js";
import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState } from "gpui-base";
import { spaces, terminals, focused, run, h2, props, openOverlay, closeOverlay, theme, settings, notify, checking, window as appWindow } from "herdr";
import {
  resolvePairModelCapabilities,
  clampReviewRounds,
  pickHeterogeneousReviewerAgent,
  buildReviewerBindArgs,
  hydrateReviewerState,
  modelDropdown,
  renderUsageRow,
  renderHistorySection,
  renderReviewerConfigCard,
  normalizeCliPreset,
} from "./reviewer_ui.js";
import { DEFAULT_ACP_ALIAS, normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe } from "@herdr/shared/agent_catalog.js";

export { resolvePairModelCapabilities, modelHasEmbeddedEffort, modelHasEmbeddedFast } from "./reviewer_ui.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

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

function normalizeWsKey(cwd) {
  const s = String(cwd ?? "").trim().replace(/\\/g, "/");
  const stripped = s.replace(/\/+$/, "");
  return !stripped && s.startsWith("/") ? "/" : stripped;
}

const _pairDialogCache = {
  configByMachine: new Map(),
  catalogByMachine: new Map(),
  statusByMain: new Map(),
};

export default class PairDialog extends View {
  init(_props, cx) {
    const p = props() ?? {};
    const explicitMain = p.main || p.terminal || p.source || "";
    let fallbackMain = "";
    if (!explicitMain && typeof focused === "function") {
      const foc = focused();
      const liveTerms = typeof terminals === "function" ? terminals() : [];
      const fAddr = foc?.terminal || "";
      if (fAddr && !liveTerms.some((x) => x?.address === fAddr)) {
        fallbackMain = fAddr;
      } else {
        fallbackMain = typeof resolvePairUiState === "function"
          ? (resolvePairUiState({
              spaces: typeof spaces === "function" ? spaces() : [],
              terminals: liveTerms,
              focused: foc,
            }).targetMain || "")
          : fAddr;
      }
    }
    const resolvedMain = explicitMain || fallbackMain || "";
    const { machine, local } = splitRemoteAddress(resolvedMain);
    this.machine = machine;
    this.mainLocal = local;
    this.mainFull = resolvedMain;
    this.loading = true;
    this._statusPromise = null;
    this._userEdited = false;
    this.busy = null;
    this.error = null;
    this.isolationIssue = null;
    this.notice = null;
    this.bound = false;
    this.manualCliMain = false;
    this.binding = null;
    this.worktreeReport = null;
    this.worktreeDiscardConfirmId = null;
    this.pairConfig = {};
    this.autoBindNew = false;
    const liveTerms = typeof terminals === "function" ? terminals() : [];
    const initTerm = liveTerms.find((x) => x.address === this.mainFull);
    this.mainCwd = String(initTerm?.cwd || "").trim();
    this.hasWorkspaceOverride = false;
    this.expandedDispatchId = null;
    this.diffCache = {};
    this.rollbackConflictId = null;
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    this.rollbackErrorHint = null;
    const machineKey = this.machine || "";
    this.catalog = mergeAgentCatalogs(
      _pairDialogCache.catalogByMachine.get(machineKey) || {},
      extractLiveAcpCatalog(liveTerms, this.machine, DEFAULT_ACP_ALIAS),
    );
    this.probingModels = false;

    this.kind = "cli";
    this.agent = "codex";
    this.model = "";
    this.effort = "";
    this.hadModel = false;
    this.hadEffort = false;
    this.fast = false;
    this.permissions = "approve-all";
    this.sandbox = true;
    this.autoCheckpoint = true;
    this.autoSyncContext = true;
    this.modelPickerOpen = false;

    // Reviewer agent state (off by default; hydrated from `spec.reviewer` in refresh).
    this.reviewerEnabled = false;
    this.reviewerKind = "cli";
    this.reviewerAgent = "claude";
    this.reviewerModel = "";
    this.reviewerEffort = "";
    this.reviewerFast = false;
    this.reviewerMaxRounds = 2;
    this.reviewerModelPickerOpen = false;

    this.taskRead = 0;
    this.replyInput = InputState.new({ value: "", placeholder: tr("Reply to worker…", "答复 Pair…") });
    this.replyTargetId = null;
    this.replySelectedByMsg = Object.create(null);
    this.replySubmittedIds = Object.create(null);
    this.timelineExpandedMsgs = {};
    this.refreshTask = (rcx) => taskUi.refresh(this, rcx).then(() => resetReplyDraftForRefresh(this));
    this.steerInput = InputState.new({value: "",placeholder: tr("Additional instructions", "补充指令")});
    this.commitInput = InputState.new({
      value: "",
      placeholder: tr("Commit SHA after manual integration", "手动合入后的提交 SHA"),
    });
    this.customArgsInput = InputState.new({
      value: "",
      placeholder: tr("Optional custom CLI launch args (e.g. my-cli --yolo)…", "可选自定义 CLI 启动命令或附加参数…"),
    });
    this.customArgsInput.on?.("change", () => { this._userEdited = true; });

    this.reviewerCustomArgsInput = InputState.new({
      value: "",
      placeholder: tr("Optional reviewer CLI args (e.g. --strict)…", "可选审查员 CLI 附加参数…"),
    });
    this.reviewerCustomArgsInput.on?.("change", () => { this._userEdited = true; });

    this.customModelInput = InputState.new({
      value: "",
      placeholder: tr("Filter models or enter custom ID…", "筛选模型或输入自定义 ID…"),
    });
    this.customModelInput.on("change", (_e, cx) => {
      cx.notify();
    });
    this.customModelInput.on("submit", (_e, cx) => {
      const val = String(this.customModelInput?.value?.() ?? "").trim();
      if (val) {
        this.selectModel(val);
        this.modelPickerOpen = false;
        cx.notify();
      }
    });

    this.reviewerCustomModelInput = InputState.new({
      value: "",
      placeholder: tr("Filter models or enter custom ID…", "筛选模型或输入自定义 ID…"),
    });
    this.reviewerCustomModelInput.on("change", (_e, cx) => {
      cx.notify();
    });
    this.reviewerCustomModelInput.on("submit", (_e, cx) => {
      const val = String(this.reviewerCustomModelInput?.value?.() ?? "").trim();
      if (val) {
        this.selectReviewerModel(val);
        this.reviewerModelPickerOpen = false;
        cx.notify();
      }
    });

    this.handle = cx.focus_handle();
    this.handle.focus();
    const cachedCfg = _pairDialogCache.configByMachine.get(machineKey);
    if (cachedCfg) this.applyConfigMeta(cachedCfg);
    const cachedStatus = (!p.awaitUnbind && this.mainFull) ? _pairDialogCache.statusByMain.get(this.mainFull) : null;
    if (cachedStatus) {
      taskUi.install(this, cachedStatus);
      this.applyHydratedSpec(this.binding?.spec ?? cachedStatus?.suggestedDefault ?? null);
    } else if (!p.awaitUnbind) {
      const lblAgent = String(initTerm?.labels?.["pair.agent"] || "").trim();
      if (lblAgent) {
        this.bound = true;
        this.agent = normalizeCliPreset(lblAgent, "codex");
      } else if (cachedCfg) {
        const wsMap = cachedCfg?.workspaces && typeof cachedCfg.workspaces === "object" ? cachedCfg.workspaces : {};
        const normCwd = normalizeWsKey(this.mainCwd);
        const wsKey = normCwd ? Object.keys(wsMap).find((k) => normalizeWsKey(k) === normCwd) : null;
        this.applyHydratedSpec((wsKey ? wsMap[wsKey] : null) ?? cachedCfg?.defaultSub ?? null);
      }
    }

    cx.spawn(async (cx) => {
      await this.refresh(cx);
      if (p.previewRollback && this.binding) {
        const id = p.dispatchId || taskUi.latest(this.binding)?.id;
        if (id) await this.doRollbackDispatch(cx, id, Boolean(p.force));
      }
    });
    cx.timer?.every(2400, (tcx) => {
      if (this.busy || this.loading || this.readingTask || this.rollbackPreview || !this.binding) return;
      // Keep refreshing while an active dispatch, pending permission/question, pending candidate,
      // or Main takeover exists so external CLI/MCP state transitions reflect promptly (#14).
      const last = taskUi.latest(this.binding);
      const bindStatus = String(this.binding.status || "").toLowerCase();
      const hasLiveWork = Boolean(
        this.binding.activeDispatchId
        || this.binding.busyOp
        || bindStatus === "starting"
        || bindStatus === "awaiting_user"
        || (!this.manualCliMain && taskUi.awaitingFirstDispatch(this.mainLocal, this.binding))
        || (!this.manualCliMain && !taskUi.unavailable(this.binding) && (
          this.binding.awareness?.hookIssue
          || (this.binding.awareness?.noticeId && !this.binding.awareness.acknowledgedMs)
          || Number(this.binding.awareness?.localEditDriftFiles) > 0
        ))
        || this.binding.pendingPermission
        || this.binding.pendingQuestion
        || (Array.isArray(this.binding.mailbox?.pending) && this.binding.mailbox.pending.length > 0)
        || this.binding.takeover
        || (last && ["pending", "dispatching", "reviewing", "blocked", "changes_requested"].includes(last.status)),
      );
      if (!hasLiveWork) return;
      this.readingTask = true;
      this.refreshTask(tcx).finally(() => { this.readingTask = false; });
    });
  }

  selectAgent(preset) {
    this._userEdited = true;
    if (this.agent === preset) return;
    this.agent = preset;
    this.model = this.effort = "";
    this.fast = this.modelPickerOpen = false;
    this.customModelInput?.set_value?.("");
  }

  _setModel(isRev, modelId) {
    this._userEdited = true;
    const clean = String(modelId ?? "").trim();
    const agent = isRev ? this.reviewerAgent : this.agent;
    const effortKey = isRev ? "reviewerEffort" : "effort";
    if (isRev) {
      this.reviewerModel = clean;
      this.reviewerCustomModelInput?.set_value?.("");
    } else {
      this.model = clean;
      this.customModelInput?.set_value?.("");
    }
    const caps = resolvePairModelCapabilities(agent, clean, this.catalog);
    if (caps.disableEffort || (this[effortKey] && !caps.efforts.includes(this[effortKey]))) this[effortKey] = "";
    if (caps.disableFast) this[isRev ? "reviewerFast" : "fast"] = false;
  }

  selectModel(modelId) { this._setModel(false, modelId); }

  selectReviewerAgent(preset) {
    this._userEdited = true;
    this.reviewerAgent = preset;
    this.reviewerModel = this.reviewerEffort = "";
    this.reviewerFast = this.reviewerModelPickerOpen = false;
    this.reviewerCustomModelInput?.set_value?.("");
  }

  selectReviewerModel(modelId) { this._setModel(true, modelId); }

  toggleReviewer(cx) {
    this._userEdited = true;
    this.reviewerEnabled = !this.reviewerEnabled;
    if (this.reviewerEnabled) {
      // Cross-model default: prefer a reviewer from a different vendor than the sub-agent.
      this.reviewerAgent = pickHeterogeneousReviewerAgent(this.agent, this.reviewerAgent);
    }
    cx.notify();
  }

  applyConfigMeta(cfgData) {
    this.pairConfig = cfgData ?? {};
    this.autoBindNew = Boolean(cfgData?.autoBindNewSessions);
    const curTerm = typeof terminals === "function" ? terminals().find((x) => x.address === this.mainFull) : null;
    this.mainCwd = String(this.binding?.cwd || curTerm?.cwd || this.mainCwd || "").trim();
    const normCwd = normalizeWsKey(this.mainCwd);
    const wsMap = cfgData?.workspaces && typeof cfgData.workspaces === "object" ? cfgData.workspaces : {};
    this.hasWorkspaceOverride = Boolean(
      normCwd && Object.keys(wsMap).some((k) => normalizeWsKey(k) === normCwd),
    );
  }

  applyHydratedSpec(spec) {
    if (spec) {
      this.kind = "cli";
      this.agent = normalizeCliPreset(spec.agent || "codex", "codex");
      this.model = String(spec.model || "");
      this.effort = String(spec.effort || "");
      this.hadModel = Boolean(this.model);
      this.hadEffort = Boolean(this.effort);
      this.fast = false;
      this.permissions = String(spec.permissions || "approve-all");
      if (!["approve-all", "ask"].includes(this.permissions)) {
        this.permissions = "ask";
      }
      this.sandbox = spec.sandbox !== false;
      this.autoCheckpoint = spec.autoCheckpoint !== false;
      this.autoSyncContext = spec.autoSyncContext !== false;
      this.customModelInput?.set_value?.("");
      this.customArgsInput?.set_value?.(Array.isArray(spec.argv) ? spec.argv.join(" ") : "");
    }
    const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
    if (caps.disableEffort) this.effort = "";
    this.fast = false;
    if (typeof hydrateReviewerState === "function") {
      Object.assign(this, hydrateReviewerState(spec, this));
      this.reviewerCustomModelInput?.set_value?.("");
      this.reviewerCustomArgsInput?.set_value?.(
        Array.isArray(spec?.reviewer?.argv) ? spec.reviewer.argv.join(" ") : "",
      );
      const revCaps = resolvePairModelCapabilities(this.reviewerAgent, this.reviewerModel, this.catalog);
      if (revCaps.disableEffort) this.reviewerEffort = "";
      this.reviewerKind = "cli";
      this.reviewerFast = false;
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
      // h2 --json writes errors to stderr. Some bridges return them on stdout.
      let detail = parsed?.error;
      if (!detail && res?.stderr) {
        try { detail = JSON.parse(res.stderr)?.error; } catch {}
      }
      if (detail?.kind === "manual_cli_main") {
        this.manualCliMain = true;
        throw new Error(manualPairHint(tr));
      }
      const err = new Error(detail?.message || String(res?.stderr || res?.stdout || "").trim() || tr("Command failed", "命令执行失败"));
      err.hint = String(detail?.hint || detail?.data?.hint || "");
      throw err;
    }
    return parsed ?? {};
  }

  async refresh(cx) {
    const serial = ++this.taskRead;
    this.loading = false;
    this.error = null;
    // Seed Grok/Cursor models from live ACP sessions immediately, before `probe` resolves.
    const machineKey = this.machine || "";
    this.catalog = mergeAgentCatalogs(this.catalog, extractLiveAcpCatalog(terminals(), this.machine, DEFAULT_ACP_ALIAS));
    cx?.notify?.();

    const statusJob = (async () => {
      let statusData = this.mainLocal ? await this.callPair(["status", "--main", this.mainLocal]) : { bound: false };
      if (this.mainLocal && Boolean(props()?.awaitUnbind) && Boolean(statusData?.bound)) {
        for (let attempt = 0; attempt < 25 && Boolean(statusData?.bound); attempt++) {
          if (typeof cx?.sleep === "function") await cx.sleep(100);
          else break;
          const next = await this.callPair(["status", "--main", this.mainLocal]).catch(() => null);
          if (next) statusData = next;
        }
      }
      if (serial !== this.taskRead) return null;
      if (this.mainFull) _pairDialogCache.statusByMain.set(this.mainFull, statusData);
      taskUi.install(this, statusData);
      this.loading = false;
      const curTerm = terminals().find((x) => x.address === this.mainFull);
      this.mainCwd = String(this.binding?.cwd || curTerm?.cwd || this.mainCwd || "").trim();
      if (!this.manualCliMain && !this._userEdited) {
        this.applyHydratedSpec(this.binding?.spec ?? statusData?.suggestedDefault ?? null);
      }
      cx?.notify?.();
      return statusData;
    })();
    this._statusPromise = statusJob;

    try {
      const statusData = await statusJob;
      if (!statusData || serial !== this.taskRead) return;
      if (this.manualCliMain) {
        this.worktreeReport = this.bound ? await this.callPair(["worktrees"]).catch(() => null) : null;
        return;
      }

      // Secondary metadata (`config`, `worktrees`, `drove probe`) never blocks binding.
      const [cfgData, worktreesData, probeRes] = await Promise.all([
        this.callPair(["config"]).catch(() => ({})),
        this.callPair(["worktrees"]).catch(() => null),
        h2(["probe", ...(this.machine ? ["--on", this.machine] : []), "--json"], { timeout: 15000 }).catch(() => null),
      ]);
      if (serial !== this.taskRead) return;
      this.worktreeReport = worktreesData;
      let shouldRefreshProbe = false;
      if (probeRes?.code === 0 && probeRes.stdout) {
        try {
          const probe = JSON.parse(probeRes.stdout);
          const merged = mergeAgentCatalogs(
            normalizeCatalogMap(probe?.agents, DEFAULT_ACP_ALIAS),
            extractLiveAcpCatalog(terminals(), this.machine, DEFAULT_ACP_ALIAS),
          );
          if (Object.keys(merged).length > 0) {
            this.catalog = merged;
            _pairDialogCache.catalogByMachine.set(machineKey, merged);
          }
          cx?.notify?.();
          shouldRefreshProbe = needsCatalogFullProbe(probe, this.catalog) && !checking();
        } catch {}
      }
      if (shouldRefreshProbe && !this.probingModels && typeof cx?.spawn === "function") {
        this.probingModels = true;
        cx.spawn(async (bgCx) => {
          try {
            const refresh = await h2(
              ["probe", "--refresh", "--json", ...(this.machine ? ["--on", this.machine] : [])],
              { timeout: 90000 },
            ).catch(() => null);
            if (refresh?.code === 0 && refresh.stdout) {
              const freshProbe = JSON.parse(refresh.stdout);
              const fresh = mergeAgentCatalogs(
                normalizeCatalogMap(freshProbe?.agents, DEFAULT_ACP_ALIAS),
                extractLiveAcpCatalog(terminals(), this.machine, DEFAULT_ACP_ALIAS),
              );
              if (Object.keys(fresh).length > 0) {
                this.catalog = fresh;
                _pairDialogCache.catalogByMachine.set(machineKey, fresh);
              }
            }
          } catch {} finally {
            this.probingModels = false;
            bgCx?.notify?.();
          }
        });
      }

      if (cfgData && Object.keys(cfgData).length > 0) {
        _pairDialogCache.configByMachine.set(machineKey, cfgData);
      }
      this.applyConfigMeta(cfgData);
      if (!this._userEdited) {
        const spec = this.binding?.spec ?? statusData?.suggestedDefault ?? null;
        if (spec) this.applyHydratedSpec(spec);
      }
    } catch (e) {
      if (serial === this.taskRead) {
        this.taskStale = true;
        this.error = String(e?.message || e);
      }
    } finally {
      if (this._statusPromise === statusJob) this._statusPromise = null;
      this.loading = false;
      cx?.notify?.();
    }
  }

  async doBind(cx, saveMode = "bind", opts = {}) {
    if (this.busy || this.manualCliMain || taskUi.unavailable(this.binding)) return;
    if ((saveMode === "bind" || !saveMode) && !this.mainLocal) return;
    if (this.loading && !this._statusPromise) return;
    this.busy = saveMode;
    this.error = null;
    this.isolationIssue = null;
    this.notice = null;
    cx.notify();
    try {
      if (this.loading && this._statusPromise) {
        await this._statusPromise.catch(() => {});
        if (this.manualCliMain || taskUi.unavailable(this.binding)) return;
      }
      const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
      const model = String(this.model ?? "").trim();
      const isCli = true;
      const common = buildSubBindArgs(this, caps);
      common.push(
        ...buildReviewerBindArgs(this, this.catalog, String(this.reviewerCustomArgsInput?.value?.() ?? "")),
      );

      const kindBadge = isCli ? " [CLI]" : "";
      const fastTag = "";
      const revTag = this.reviewerEnabled
        ? ` + ${tr("Rev", "审")}:${this.reviewerAgent} (${clampReviewRounds(this.reviewerMaxRounds)}${tr("rounds", "轮")})`
        : "";
      if (saveMode === "save_default" || saveMode === true) {
        await this.callPair(["config-set", "--auto-bind", String(this.autoBindNew), ...common]);
        this.notice = tr("Saved as global default Pair sub-agent.", "已保存为全局默认 Pair 配置。");
        notify?.({ title: tr("Pair Default Saved", "默认 Pair 已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${revTag}`, level: "info" });
      } else if (saveMode === "save_workspace" && this.mainCwd) {
        await this.callPair(["config-set", "--workspace", this.mainCwd, ...common]);
        this.notice = tr(`Saved default Pair sub-agent for ${this.mainCwd}.`, `已保存当前工作区 (${this.mainCwd}) 默认 Pair 配置。`);
        notify?.({ title: tr("Workspace Pair Saved", "工作区默认 Pair 已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${revTag}`, level: "info" });
      } else {
        const bindArgs = ["bind", "--main", this.mainLocal, ...common];
        if (this.mainCwd) bindArgs.push("--cwd", this.mainCwd);
        if (opts?.initEmptyCommit) bindArgs.push("--init-empty-commit");
        const res = await this.callPair(bindArgs, 60000);
        if (!res?.subAddr) {
          const lastError = String(res?.lastError || "").trim();
          const failure = bindFailure({ message: lastError }, { cwd: this.mainCwd, mainLabel: this.mainFull, tr });
          if (failure.issue) {
            this.isolationIssue = failure.issue;
            this.error = failure.message;
            if (typeof notify === "function") {
              notify({ title: tr("Pair Sub-Agent Not Started", "副手未能启动"), body: failure.toast || failure.message, level: "error" });
            }
            return;
          }
          this.error = lastError || tr(
            "Binding saved, but the sub-agent could not start because the isolated workspace is not ready.",
            "绑定已保存，但隔离工作区尚未就绪，Pair 未能启动。",
          );
          notify?.({ title: tr("Pair Sub-Agent Not Started", "Pair 未能启动"), body: this.error, level: "error" });
          return;
        }
        const subTag = res?.subAddr ? ` [${res.subAddr}]` : "";
        const bindStatus = String(res?.status || "").toLowerCase();
        if (this.mainFull) {
          _pairDialogCache.statusByMain.set(this.mainFull, { bound: true, binding: res, manualCliMain: false });
        }
        if (bindStatus === "awaiting_user" || bindStatus === "starting") {
          taskUi.install?.(this, { bound: true, binding: res, manualCliMain: false });
          this.bound = true;
          this.binding = res;
          this.taskStale = false;
          this.notice = String(res?.startupMessage || "").trim() || (bindStatus === "awaiting_user"
            ? tr("Worker started but needs your action in its terminal.", "Pair 已启动，但需要在终端中处理启动确认。")
            : tr("Worker is starting…", "Pair 正在启动…"));
          notify?.({
            title: bindStatus === "awaiting_user" ? tr("Worker Awaiting Action", "Pair 等待处理") : tr("Worker Starting", "Pair 启动中"),
            body: `${this.mainFull} → ${this.agent}${kindBadge}${model ? ` (${model})` : ""}${revTag}${subTag} · ${this.notice}`,
            level: "info",
          });
          cx.notify();
          return;
        }
        const hookHint = taskUi.awaitingFirstDispatch(this.mainLocal, res) && res.fullSpecInjectedEpoch < res.bindingEpoch
          ? tr(" · If the next message misses Pair, check the Pair panel for hook status.", " · 若下一轮未收到协作提示，可在 Pair 面板查看钩子状态。")
          : "";
        notify?.({
          title: tr("Paired CLI Sub-Agent", "已绑定 CLI Pair"),
          body: `${this.mainFull} → ${this.agent}${kindBadge}${model ? ` (${model})` : ""}${revTag}${subTag}${hookHint}`,
          level: "info",
        });
        closeOverlay(props()?.overlay);
        return;
      }
      await this.refresh(cx);
    } catch (e) {
      const failure = bindFailure(e, {
        initEmptyCommit: Boolean(opts?.initEmptyCommit),
        cwd: this.mainCwd,
        mainLabel: this.mainFull,
        tr,
      });
      this.isolationIssue = failure.issue;
      this.error = failure.message;
      notify?.({ title: tr("Pair Bind Failed", "绑定 Pair 失败"), body: failure.toast || failure.message, level: "error" });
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

  toggleHistoryExpand(cx, rec) {
    return taskUi.expand(this, cx, rec);
  }

  // Confirm only the previewed dispatch and checkout. Force needs its own preview.
  async doRollbackDispatch(cx, dispatchId = null, force = false) {
    if (this.busy) return;
    this.taskRead++;
    this.busy = "rollback";
    this.error = null;
    this.notice = null;
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    this.rollbackConflictId = null;
    this.rollbackErrorHint = null;
    cx.notify();
    try {
      const args = ["rollback", "--main", this.mainLocal, "--dry-run"];
      if (dispatchId) args.push("--dispatch-id", dispatchId);
      if (force) args.push("--force");
      const pv = await this.callPair(args);
      const boundId = String(pv?.dispatchId || "").trim();
      if (!boundId) {
        this.rollbackPreview = null;
        this.error = tr(
          "Rollback preview returned no dispatch id; refusing to act.",
          "回滚预览未返回派发 ID，拒绝执行。",
        );
        cx.notify();
        return;
      }
      if (pv.mode === "v2-discard-preview" && !pv.expectedTree && !pv.conflicts?.length) {
        this.error = tr("Update Core to confirm the live checkout.", "请更新 Core 后再确认丢弃当前工作区。");
        return;
      }
      if (pv.mode === "already_rolled_back" && pv.status === "rolled_back" && (!dispatchId || dispatchId === boundId)) {
        this.notice = tr("Already rolled back.", "该派发已回滚。");
        await taskUi.refresh(this, cx);
        return;
      }
      const supported = ["patch", "v2-revert-preview", "v2-worktree-revert-preview", "v2-discard-preview", "v2-manual-preview"];
      if ((dispatchId && dispatchId !== boundId) || pv.status !== "dry_run" || (force ? pv.mode !== "force" : !supported.includes(pv.mode))) {
        this.error = tr("Preview does not match this dispatch. Refresh first.", "预览与当前派发不匹配，请刷新。");
        return;
      }
      this.rollbackPreview = {
        dispatchId: boundId,
        expectedTree: pv?.expectedTree,
        mode: pv.mode,
        affectedFiles: Array.isArray(pv?.affectedFiles) ? pv.affectedFiles.map(String) : [],
        conflicts: Array.isArray(pv?.conflicts) ? pv.conflicts.map(String) : [],
        warnings: Array.isArray(pv?.warnings) ? pv.warnings.map(String) : [],
        force: Boolean(force),
      };
      if (this.rollbackPreview.conflicts.length > 0 || pv.mode === "v2-manual-preview") {
        this.error = tr(
          `Rollback preview found conflicts for ${boundId}: ${this.rollbackPreview.conflicts.join("; ")}`,
          `派发 ${boundId} 的回滚预览发现冲突：${this.rollbackPreview.conflicts.join("；")}`,
        );
        this.rollbackConflictId = this.rollbackPreview.mode.startsWith("v2-") ? null : boundId;
        cx.notify();
        return;
      }
      if (force) {
        // Explicit second confirmation: the force preview is shown, nothing is rolled back yet.
        this.rollbackForceConfirmId = boundId;
        cx.notify();
        return;
      }
      cx.notify();
    } catch (e) {
      const msg = String(e?.message || e);
      const hint = String(e?.hint || "");
      this.rollbackErrorHint = hint;
      this.error = hint ? `${msg}\n${hint}` : msg;
      // Offer the force path only when the error/hint says --force is available (external-only
      // refusals carry no force suggestion and must stay final).
      if ((hint + msg).includes("--force")) {
        this.rollbackConflictId = dispatchId || "__latest__";
      }
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  async runRollback(cx, dispatchId = null, force = false) {
    const args = ["rollback", "--main", this.mainLocal];
    if (dispatchId) args.push("--dispatch-id", dispatchId);
    if (force) args.push("--force");
    const preview = this.rollbackPreview;
    if (!preview || dispatchId !== preview.dispatchId || force !== preview.force || preview.conflicts.length || (force && this.rollbackForceConfirmId !== dispatchId)) {
      throw new Error(tr("Preview again before confirming.", "请重新预览后再确认。"));
    }
    if (preview.expectedTree) {
      args.push("--expected-tree", preview.expectedTree);
    }
    const res = await this.callPair(args);
    this.rollbackConflictId = null;
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    if (res.dispatchId !== dispatchId || res.status !== "rolled_back") throw new Error(tr("Check rollback status.", "请核对回滚结果。"));
    const msg = res.mode === "already_rolled_back" ? tr("Already rolled back.", "该派发已回滚。")
      : res?.mode === "v2-revert" ? tr("Revert committed.", "已提交撤销改动。")
      : res?.mode === "v2-worktree-revert" ? tr("Undid the applied changes.", "已撤销应用到工作区的改动。")
      : res?.mode === "v2-discard" ? tr("Isolated checkout discarded.", "已丢弃隔离工作区。")
      : tr(
      `Rolled back dispatch ${res?.dispatchId || dispatchId || ""}${res?.surgical ? " (sub-authored patch reversed)" : " (full snapshot)"}.`,
      `已回滚派发 ${res?.dispatchId || dispatchId || ""}${res?.surgical ? "（仅反转 Pair 补丁）" : "（完整快照恢复）"}。`,
    );
    this.notice = msg;
    if (typeof notify === "function") {
      notify({ title: tr("Pair Mode", "主从协同"), body: msg, level: "info" });
    }
    await this.refresh(cx);
  }

  async executeRollback(cx, dispatchId = null, force = false) {
    if (this.busy) return;
    this.taskRead++;
    this.busy = "rollback";
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      await this.runRollback(cx, dispatchId, force);
    } catch (e) {
      this.dismissRollbackPreview(cx);
      await taskUi.refresh(this, cx);
      this.error = [e.message, e.hint].filter(Boolean).join(" · ");
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  dismissRollbackPreview(cx) {
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    this.rollbackConflictId = null;
    this.rollbackErrorHint = null;
    cx.notify();
  }

  openTempWorktreeClose(spec) {
    closeOverlay(props()?.overlay);
    openOverlay(spec);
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
      await taskUi.refresh(this, cx);
      this.error = String(e?.message || e);
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  openWorker() {
    const addr = this.binding?.subAddr ? qualifyAddress(this.binding.subAddr, this.machine) : null;
    if (!addr) return;
    closeOverlay(props()?.overlay);
    run("terminal.peek", { terminal: addr });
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
    return modelDropdown(t, {
      idPrefix: "pair-model",
      value: this.model,
      open: this.modelPickerOpen,
      caps,
      customInput: this.customModelInput,
      loading: Boolean(this.probingModels),
      onToggle: () => {
        this.modelPickerOpen = !this.modelPickerOpen;
        if (this.modelPickerOpen) this.customModelInput?.set_value?.("");
      },
      onPick: (m) => {
        this.selectModel(m);
        this.modelPickerOpen = false;
      },
    });
  }

  render(_cx) {
    const t = theme();
    const curTerm = terminals().find((x) => x.address === this.mainFull);
    const mainTitle = curTerm?.labels?.["herdr.name"] || curTerm?.name || this.mainFull || tr("Current Agent", "当前 Agent");
    const subAddrFull = this.binding?.subAddr ? qualifyAddress(this.binding.subAddr, this.machine) : null;
    const subLive = Boolean(this.binding?.subLive && subAddrFull);
    const reviewerAddrFull = this.binding?.reviewerAddr ? qualifyAddress(this.binding.reviewerAddr, this.machine) : null;
    const reviewerLive = Boolean(this.binding?.reviewerLive && reviewerAddrFull);
    const st = taskUi.worker(this.binding);
    const latest = taskUi.latest(this.binding);
    const taskCard = taskUi.render(this, t);
    const worktreeAlerts = renderWorktreeAlerts(this, t);
    const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
    const hasRollback = !this.binding?.activeTask && (latest?.preRef || latest?.candidate) && latest.status !== "rolled_back";
    const timelineSection = renderTimelineSection(this, t);
    const usageRow = renderUsageRow(this, t);
    const historySection = renderHistorySection(this, t);
    const rawWinH = typeof appWindow === "function" ? Number(appWindow()?.height) : 0;
    const winH = rawWinH > 200 ? rawWinH : 740;
    const errorBanner = this.error
      || ((this.binding?.status === "error" || !this.binding?.subAddr)
        ? String(this.binding?.lastError || "").trim()
        : "");
    const isolationIssue = this.isolationIssue || classifyIssue(errorBanner);
    const plainErrorBanner = isolationIssue ? "" : errorBanner;
    const chromeH = 170 + (errorBanner ? 42 : 0) + (this.notice ? 42 : 0);
    const maxBodyH = Math.max(220, Math.floor(winH * 0.85) - chromeH);
    const blocked = this.manualCliMain || taskUi.unavailable(this.binding);
    const noMain = !this.mainLocal;
    const openSpaces = typeof spaces === "function" ? spaces() : [];
    const pairMains = noMain && typeof isPairMainCapable === "function"
      ? terminals().filter((x) => isPairMainCapable(x))
      : [];
    const scrollViewportH = this.manualCliMain && !this.bound ? 90 : Math.min(maxBodyH, 580);

    return v_flex()
      .id("pair-dialog")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .bg(t.popover)
      .text_color(t.foreground)
      .on_mouse_down("left", (_e, cx) => {
        if (this.modelPickerOpen || this.reviewerModelPickerOpen) {
          this.modelPickerOpen = false;
          this.reviewerModelPickerOpen = false;
          cx.notify();
        }
      })
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          if (this.modelPickerOpen || this.reviewerModelPickerOpen) {
            this.modelPickerOpen = false;
            this.reviewerModelPickerOpen = false;
            cx.notify();
          } else {
            closeOverlay(props()?.overlay);
          }
        }
      })
      // Pinned header: title, status pill and notices stay visible while the body scrolls.
      .child(
        v_flex()
          .flex_none()
          .w_full()
          .px(16)
          .pt(16)
          .pb(10)
          .gap(8)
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
                        this.manualCliMain ? tr("Pair Mode", "Pair 协同")
                          : tr("Pair Mode · CLI Sub-Agent", "Pair 协同（CLI）"),
                      ),
                  )
                  .child(
                    div()
                      .text_size(11.8)
                      .text_color(t.muted)
                      .child(
                        this.manualCliMain ? mainTitle
                          : tr(`Main session: ${mainTitle} · Sub-agent runs in background CLI PTY`, `主会话：${mainTitle} · Pair 运行于后台静默 CLI 终端`),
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
          .when(Boolean(isolationIssue), (el) => {
            const card = renderIsolationCard(this, t, isolationIssue, tr);
            return card ? el.child(card) : el;
          })
          .when(Boolean(plainErrorBanner), (el) =>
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
                .child(plainErrorBanner),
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
      )
      // Scrollable body: explicit viewport height so `Scrollable` (`size_full`) always has a definite scroll box inside fit-content Dialogs.
      .child(
        div()
          .id("pair-dialog-scroll")
          .w_full()
          .h(scrollViewportH)
          .min_h(0)
          .overflow_y_scrollbar()
          .child(
            v_flex()
              .w_full()
              .min_w(0)
              .px(16)
              .py(4)
              .gap(12)
              .when(this.manualCliMain && !this.error, (el) =>
                el.child(div().id("pair-manual-main").text_size(12.5).child(manualPairHint(tr))),
              )
              .when(noMain && !blocked, (el) =>
                el.child(
                  v_flex()
                    .id("pair-no-main-guide")
                    .p(10)
                    .gap(8)
                    .rounded(8)
                    .bg(t.surface)
                    .border_1()
                    .border_color(t.border)
                    .child(
                      div()
                        .text_size(12)
                        .text_color(t.muted)
                        .child(
                          pairMains.length > 0
                            ? tr("Select a running main agent below to bind a sub-agent, or save global defaults.", "请选择下方运行中的主智能体绑定 Pair，或先预设全局默认配置。")
                            : tr("Start a supported CLI main agent first to bind a Pair sub-agent.", "请先启动受支持的 CLI 主智能体，即可为其绑定 Pair。"),
                        ),
                    )
                    .when(pairMains.length > 0, (mEl) =>
                      mEl.child(
                        h_flex()
                          .flex_wrap()
                          .gap(6)
                          .children(
                            pairMains.slice(0, 6).map((m, i) =>
                              this.pill(
                                `pair-pick-main-${i}`,
                                m.labels?.["herdr.name"] || m.name || m.address,
                                false,
                                (_e, evCx) => {
                                  const { machine, local } = splitRemoteAddress(m.address);
                                  this.machine = machine;
                                  this.mainLocal = local;
                                  this.mainFull = m.address;
                                  this.refresh(evCx);
                                },
                              ),
                            ),
                          ),
                      ),
                    )
                    .when(pairMains.length === 0, (mEl) =>
                      mEl.child(
                        h_flex()
                          .flex_wrap()
                          .gap(6)
                          .child(
                            this.pill("pair-guide-new-agent", tr("+ Start Main Agent", "+ 启动主智能体"), true, () => {
                              closeOverlay(props()?.overlay);
                              if (typeof openOverlay === "function") {
                                openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 544, props: { pairGuide: true } });
                              }
                            }),
                          )
                          .when(openSpaces.length === 0, (sEl) =>
                            sEl.child(
                              this.pill("pair-guide-new-space", tr("+ New Space", "+ 新建工作区"), false, () => {
                                closeOverlay(props()?.overlay);
                                run("space.new");
                              }),
                            ),
                          ),
                      ),
                    ),
                ),
              )
              .when(Boolean(this.rollbackPreview), (el) => el.child(renderRollbackPreview(this, t)))
              .when(Boolean(worktreeAlerts), (el) => el.child(worktreeAlerts))
              .when(Boolean(taskCard), (el) => el.child(taskCard))
              .when(timelineSection !== null, (el) => el.child(timelineSection))
              .when(!blocked, (el) => el.child(renderSubConfigFields(this, t, caps)))
              .when(!blocked && this.reviewerEnabled, (el) => el.child(renderReviewerConfigCard(this, t)))
              .when(usageRow !== null, (el) => el.child(usageRow))
              .when(historySection !== null, (el) => el.child(historySection))
          )
      )
      // Pinned footer: the action pills stay visible and clickable while the body scrolls.
      .child(
        v_flex()
          .flex_none()
          .w_full()
          .px(16)
          .pt(10)
          .pb(14)
          .border_t(1)
          .border_color(t.border)
          .gap(8)
          .child(
            h_flex()
              .flex_wrap()
              .gap(6)
              .when(subLive, (el) =>
                el.child(
                  this.pill("pair-act-peek", tr("Peek Pair", "查看 Pair"), false, () => {
                    closeOverlay(props()?.overlay);
                    run("terminal.peek", { terminal: subAddrFull });
                  }),
                ),
              )
              .when(reviewerLive, (el) =>
                el.child(
                  this.pill("pair-act-peek-rev", tr("Peek Reviewer", "查看审查员"), false, () => {
                    closeOverlay(props()?.overlay);
                    run("terminal.peek", { terminal: reviewerAddrFull });
                  }),
                ),
              )
              .when(this.bound && hasRollback, (el) =>
                el.child(
                  this.pill("pair-act-rb", tr("Rollback Last", "回滚上次"), false, (_e, cx) => {
                    this.doRollbackDispatch(cx, latest.id, false);
                  }),
                ),
              )
              .when(Boolean(this.rollbackConflictId && (this.rollbackConflictId === "__latest__" || this.rollbackConflictId === latest?.id)), (el) =>
                el.child(
                  this.pill("pair-act-rbf", tr("Force Rollback", "强制回滚"), true, (_e, cx) => {
                    this.doRollbackDispatch(cx, this.rollbackConflictId === "__latest__" ? latest?.id : this.rollbackConflictId, true);
                  }, "#ef4444"),
                ),
              )
              .when(this.bound && !blocked, (el) =>
                el.child(
                  this.pill("pair-act-reset", tr("Reset", "重置上下文"), false, (_e, cx) => {
                    this.doSimpleAction(cx, "reset", ["reset", "--main", this.mainLocal], tr("Pair context reset.", "已重置 Pair 上下文。"));
                  }),
                ),
              )
              .when(this.bound, (el) =>
                el.child(
                  this.pill("pair-act-unbind", tr("Unbind", "解绑"), false, (_e, cx) => {
                    return taskUi.unbind(this, cx, latest);
                  }),
                ),
              ),
          )
          .when(blocked, (el) =>
            el.child(this.pill("pair-act-close", tr("Close", "关闭"), false, () => closeOverlay(props()?.overlay))),
          )
          .when(!blocked, (el) => el.child(
            h_flex()
              .flex_wrap()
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
              .when(!noMain, (el) =>
                el.child(
                  this.pill(
                    "pair-act-bind",
                    this.busy === "bind"
                      ? tr("Binding…", "绑定中…")
                      : this.bound
                        ? (String(this.binding?.status || "").toLowerCase() === "error"
                          ? tr("Retry Pair", "重试启动 Pair")
                          : String(this.binding?.status || "").toLowerCase() === "starting"
                            ? tr("Restart Pair", "重新启动 Pair")
                            : tr("Update Pair", "更新 Pair"))
                        : tr("Bind Pair", "绑定 Pair"),
                    true,
                    (_e, cx) => {
                      this.doBind(cx, "bind");
                    },
                  ),
                ),
              ),
          )),
      );
  }
}
