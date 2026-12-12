// 1-to-1 Master / Sub-Agent (Pair Mode) binding and management dialog.
// Main agent may be a CLI terminal (t*) or ACP session (a*); sub-agent may be headless ACP (a*, default) or background CLI PTY (t*).
// An optional strictly read-only Reviewer agent can ride alongside the sub-agent (config card in reviewer_ui.js).
// Props: { overlay, main }.

import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { terminals, focused, run, h2, props, closeOverlay, theme, settings, notify, checking, window as appWindow } from "herdr";
import {
  ACP_PRESETS,
  CLI_PRESETS,
  EFFORT_LABELS,
  statusMeta,
  resolvePairModelCapabilities,
  clampReviewRounds,
  pickHeterogeneousReviewerAgent,
  buildReviewerBindArgs,
  hydrateReviewerState,
  modelDropdown,
  renderUsageRow,
  renderHistorySection,
  renderReviewerConfigCard,
} from "./reviewer_ui.js";
import { DEFAULT_ACP_ALIAS, normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe } from "@herdr/shared/agent_catalog.js";

export { resolvePairModelCapabilities, modelHasEmbeddedEffort, modelHasEmbeddedFast } from "./reviewer_ui.js";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);

const PERMS = [
  { id: "approve-all", en: "Approve All (Sandbox)", zh: "全放行（配合沙盒）" },
  { id: "approve-reads", en: "Approve Reads", zh: "仅放行只读" },
  { id: "ask", en: "Ask Every Time", zh: "每次确认" },
];
const CLI_PERMS = [
  { id: "approve-all", en: "Auto-Approve (YOLO + Sandbox)", zh: "自主放行（YOLO + 沙盒）" },
  { id: "ask", en: "Interactive Confirm", zh: "交互确认" },
];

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
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    this.rollbackErrorHint = null;
    this.catalog = {};
    this.probingModels = false;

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

    // Reviewer agent state (off by default; hydrated from `spec.reviewer` in refresh).
    this.reviewerEnabled = false;
    this.reviewerKind = "acp";
    this.reviewerAgent = "claude";
    this.reviewerModel = "";
    this.reviewerEffort = "";
    this.reviewerFast = false;
    this.reviewerMaxRounds = 2;
    this.reviewerModelPickerOpen = false;

    this.commitInput = InputState.new({
      value: "",
      placeholder: tr("Commit SHA after manual integration", "手动合入后的提交 SHA"),
    });
    this.customArgsInput = InputState.new({
      value: "",
      placeholder: tr("Optional custom CLI launch args (e.g. my-cli --yolo)…", "可选自定义 CLI 启动命令或附加参数…"),
    });

    this.reviewerCustomArgsInput = InputState.new({
      value: "",
      placeholder: tr("Optional reviewer CLI args (e.g. --strict)…", "可选审查员 CLI 附加参数…"),
    });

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
    this.customModelInput?.set_value?.("");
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

  selectReviewerAgent(preset) {
    this.reviewerAgent = preset;
    this.reviewerModel = "";
    this.reviewerEffort = "";
    this.reviewerFast = false;
    this.reviewerModelPickerOpen = false;
    this.reviewerCustomModelInput?.set_value?.("");
  }

  selectReviewerModel(modelId) {
    const clean = String(modelId ?? "").trim();
    this.reviewerModel = clean;
    this.reviewerCustomModelInput?.set_value?.("");
    const caps = resolvePairModelCapabilities(this.reviewerAgent, this.reviewerModel, this.catalog);
    if (caps.disableEffort) {
      this.reviewerEffort = "";
    } else if (this.reviewerEffort && !caps.efforts.includes(this.reviewerEffort)) {
      this.reviewerEffort = "";
    }
    if (caps.disableFast) {
      this.reviewerFast = false;
    }
  }

  toggleReviewer(cx) {
    this.reviewerEnabled = !this.reviewerEnabled;
    if (this.reviewerEnabled) {
      // Cross-model default: prefer a reviewer from a different vendor than the sub-agent.
      this.reviewerAgent = pickHeterogeneousReviewerAgent(this.agent, this.reviewerAgent);
    }
    cx.notify();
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
      const err = new Error(detail?.message || String(res?.stderr || res?.stdout || "").trim() || tr("Command failed", "命令执行失败"));
      err.hint = String(detail?.hint || detail?.data?.hint || "");
      throw err;
    }
    return parsed ?? {};
  }

  async refresh(cx) {
    this.loading = true;
    this.error = null;
    // Seed Grok/Cursor models from live ACP sessions immediately, before `drove probe` resolves.
    this.catalog = mergeAgentCatalogs(this.catalog, extractLiveAcpCatalog(terminals(), this.machine, DEFAULT_ACP_ALIAS));
    cx?.notify?.();
    try {
      let [statusData, cfgData, probeRes] = await Promise.all([
        this.mainLocal ? this.callPair(["status", "--main", this.mainLocal]) : Promise.resolve({ bound: false }),
        this.callPair(["config"]).catch(() => ({})),
        h2(["drove", "probe", ...(this.machine ? ["--on", this.machine] : []), "--json"], { timeout: 15000 }).catch(() => null),
      ]);

      // If the user just closed the previous sub-agent and immediately clicked `+ Pair` while
      // `pair.unbind` is still finishing on Core, wait briefly until Core reflects the unbind so
      // re-adding opens with the exact same clean `Bind Sub-Agent` flow as the first time.
      if (this.mainLocal && Boolean(props()?.awaitUnbind) && Boolean(statusData?.bound)) {
        for (let attempt = 0; attempt < 25 && Boolean(statusData?.bound); attempt++) {
          if (typeof cx?.sleep === "function") {
            await cx.sleep(100);
          } else {
            break;
          }
          const next = await this.callPair(["status", "--main", this.mainLocal]).catch(() => null);
          if (next) statusData = next;
        }
      }

      let shouldRefreshProbe = false;
      if (probeRes?.code === 0 && probeRes.stdout) {
        try {
          const probe = JSON.parse(probeRes.stdout);
          const merged = mergeAgentCatalogs(
            normalizeCatalogMap(probe?.agents, DEFAULT_ACP_ALIAS),
            extractLiveAcpCatalog(terminals(), this.machine, DEFAULT_ACP_ALIAS),
          );
          this.catalog = Object.keys(merged).length > 0 ? merged : this.catalog;
          cx?.notify?.();
          shouldRefreshProbe = needsCatalogFullProbe(probe, this.catalog) && !checking();
        } catch {}
      }
      if (shouldRefreshProbe && !this.probingModels && typeof cx?.spawn === "function") {
        this.probingModels = true;
        cx.spawn(async (bgCx) => {
          try {
            const refresh = await h2(
              ["drove", "probe", "--refresh", "--json", ...(this.machine ? ["--on", this.machine] : [])],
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
              }
            }
          } catch {} finally {
            this.probingModels = false;
            bgCx?.notify?.();
          }
        });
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
        this.customModelInput?.set_value?.("");
        this.customArgsInput?.set_value?.(Array.isArray(spec.argv) ? spec.argv.join(" ") : "");
      }
      const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
      if (caps.disableEffort) this.effort = "";
      if (caps.disableFast) this.fast = false;

      // Reviewer config rides on the same spec (`spec.reviewer`); off when absent.
      Object.assign(this, hydrateReviewerState(spec, this));
      this.reviewerCustomModelInput?.set_value?.("");
      const revCaps = resolvePairModelCapabilities(this.reviewerAgent, this.reviewerModel, this.catalog);
      if (revCaps.disableEffort) this.reviewerEffort = "";
      if (revCaps.disableFast) this.reviewerFast = false;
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
      // Reviewer flags (`--no-reviewer` when the toggle is off, keeping earlier config explicit).
      common.push(
        ...buildReviewerBindArgs(this, this.catalog, String(this.reviewerCustomArgsInput?.value?.() ?? "")),
      );

      const kindBadge = isCli ? " [CLI]" : "";
      const fastTag = !isCli && !caps.disableFast && this.fast ? " ⚡Fast" : "";
      const revTag = this.reviewerEnabled
        ? ` + ${tr("审", "审")}:${this.reviewerAgent} (${clampReviewRounds(this.reviewerMaxRounds)}${tr("rounds", "轮")})`
        : "";
      if (saveMode === "save_default" || saveMode === true) {
        await this.callPair(["config-set", "--auto-bind", String(this.autoBindNew), ...common]);
        this.notice = tr("Saved as global default Pair sub-agent.", "已保存为全局默认副 Agent 配置。");
        if (typeof notify === "function") {
          notify({ title: tr("Pair Default Saved", "默认副手已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}${revTag}`, level: "info" });
        }
      } else if (saveMode === "save_workspace" && this.mainCwd) {
        await this.callPair(["config-set", "--workspace", this.mainCwd, ...common]);
        this.notice = tr(`Saved default Pair sub-agent for ${this.mainCwd}.`, `已保存当前工作区 (${this.mainCwd}) 默认副手配置。`);
        if (typeof notify === "function") {
          notify({ title: tr("Workspace Pair Saved", "工作区默认副手已保存"), body: `${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}${revTag}`, level: "info" });
        }
      } else {
        const bindArgs = ["bind", "--main", this.mainLocal, ...common];
        if (this.mainCwd) bindArgs.push("--cwd", this.mainCwd);
        const res = await this.callPair(bindArgs, 60000);
        const subTag = res?.subAddr ? ` [${res.subAddr}]` : "";
        if (typeof notify === "function") {
          notify({
            title: isCli ? tr("Paired CLI Sub-Agent", "已绑定 CLI 副 Agent") : tr("Paired ACP Sub-Agent", "已绑定 ACP 副 Agent"),
            body: `${this.mainFull} → ${this.agent}${kindBadge}${model ? ` (${model})` : ""}${fastTag}${revTag}${subTag}`,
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
    this.commitInput.set_value("");
    if ((rec.candidate || rec.patchFile || (rec.preRef && rec.postRef)) && !this.diffCache[rec.id]) {
      this.diffCache[rec.id] = { loading: true, patch: "" };
      cx.notify();
      try {
        const d = await this.callPair(["diff", "--main", this.mainLocal, "--dispatch-id", rec.id]);
        this.diffCache[rec.id] = { loading: false, patch: String(d?.patch || ""), truncated: Boolean(d?.truncated) };
      } catch (e) {
        this.diffCache[rec.id] = { loading: false, patch: "", error: String(e?.message || e) };
      }
      cx.notify();
    }
  }

  async decideCandidate(cx, rec, action) {
    if (this.busy || rec?.status !== "pending" || !rec.candidate?.commit) return;
    this.busy = action;
    this.error = this.notice = null;
    this.dismissRollbackPreview(cx);
    cx.notify();
    try {
      const args = [action, "--main", this.mainLocal, "--dispatch-id", rec.id];
      if (action === "merge") args.push("--candidate", rec.candidate.commit);
      if (action === "merged") {
        const sha = String(this.commitInput.value() || "").trim();
        if (!sha) throw new Error(tr("Enter the landed commit SHA.", "请填写实际合入的提交 SHA。"));
        args.push("--commit", sha);
      }
      const result = await this.callPair(args);
      this.commitInput.set_value("");
      await this.refresh(cx);
      if (action === "merge" && !result.merged) {
        this.error = [result.reason, result.files?.join(", "), result.hint].filter(Boolean).join(" · ");
      } else {
        this.notice = action === "reject"
          ? tr("Checkout kept for rework.", "已保留工作区，可继续派发返工。")
          : tr("Integrated", "已合入") + " " + result.landedCommit;
      }
    } catch (e) {
      this.error = [e.message, e.hint].filter(Boolean).join(" · ");
    } finally {
      this.busy = null;
      cx.notify();
    }
  }

  // Rollback flow: ALWAYS stop at the dry-run preview first (`pair rollback --dry-run`) and show
  // the affected files with Confirm / Dismiss — there is NO automatic fall-through to a real
  // rollback. Every follow-up binds to the dispatch id the preview reported (so state cannot
  // shift between preview and action); a preview without an id is refused outright. Force
  // (full snapshot overwrite) additionally requires an explicit second confirmation, and is
  // only offered when the core error/hint says `--force` is available (external-only
  // dispatches stay refused with no force path).
  async doRollbackDispatch(cx, dispatchId = null, force = false) {
    if (this.busy) return;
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
      this.rollbackPreview = {
        dispatchId: boundId,
        mode: String(pv?.mode || (force ? "force" : "patch")),
        affectedFiles: Array.isArray(pv?.affectedFiles) ? pv.affectedFiles.map(String) : [],
        conflicts: Array.isArray(pv?.conflicts) ? pv.conflicts.map(String) : [],
        warnings: Array.isArray(pv?.warnings) ? pv.warnings.map(String) : [],
        force: Boolean(force),
      };
      if (this.rollbackPreview.conflicts.length > 0) {
        // Conflict preview: rendered WITH Force & Dismiss, bound to the preview dispatch id
        // (even when the rollback targeted "latest"). Force re-previews and then requires
        // its own second confirmation.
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
      // Ordinary clean preview: affectedFiles + Confirm / Dismiss stay on screen until the
      // user confirms; no automatic execution.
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

  // Unguarded core of the real rollback call (also used by doRollbackDispatch after its preview).
  async runRollback(cx, dispatchId = null, force = false) {
    const args = ["rollback", "--main", this.mainLocal];
    if (dispatchId) args.push("--dispatch-id", dispatchId);
    if (force) args.push("--force");
    const res = await this.callPair(args);
    this.rollbackConflictId = null;
    this.rollbackPreview = null;
    this.rollbackForceConfirmId = null;
    const msg = res?.mode === "v2-revert" ? tr("Revert committed.", "已提交撤销改动。")
      : res?.mode === "v2-discard" ? tr("Isolated checkout discarded.", "已丢弃隔离工作区。")
      : tr(
      `Rolled back dispatch ${res?.dispatchId || dispatchId || ""}${res?.surgical ? " (sub-authored patch reversed)" : " (full snapshot)"}.`,
      `已回滚派发 ${res?.dispatchId || dispatchId || ""}${res?.surgical ? "（仅反转副手补丁）" : "（完整快照恢复）"}。`,
    );
    this.notice = msg;
    if (typeof notify === "function") {
      notify({ title: tr("Pair Mode", "主从协同"), body: msg, level: "info" });
    }
    await this.refresh(cx);
  }

  async executeRollback(cx, dispatchId = null, force = false) {
    if (this.busy) return;
    this.busy = "rollback";
    this.error = null;
    this.notice = null;
    cx.notify();
    try {
      await this.runRollback(cx, dispatchId, force);
    } catch (e) {
      this.error = String(e?.message || e);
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
    const reviewerAddrFull = this.binding?.reviewerAddr ? qualifyAddress(this.binding.reviewerAddr, this.machine) : null;
    const reviewerLive = Boolean(this.binding?.reviewerLive && reviewerAddrFull);
    const st = statusMeta(this.binding?.status);
    const caps = resolvePairModelCapabilities(this.agent, this.model, this.catalog);
    const hasRollback = (Array.isArray(this.binding?.history) ? this.binding.history : []).some((r) => Boolean(r?.preRef || r?.candidate) && r.status !== "rolled_back");
    const usageRow = renderUsageRow(this, t);
    const historySection = renderHistorySection(this, t);
    const rawWinH = typeof appWindow === "function" ? Number(appWindow()?.height) : 0;
    const winH = rawWinH > 200 ? rawWinH : 740;
    const chromeH = 130 + (this.error ? 42 : 0) + (this.notice ? 42 : 0);
    const maxBodyH = Math.max(220, Math.floor(winH * 0.85) - chromeH);
    // Always pass an explicit height to `#pair-dialog-scroll`: `overflow_y_scrollbar()` wraps its
    // content in `Scrollable` (`.size_full()` + `overflow_y_scroll`), which collapses to 0px inside
    // a fit-content (`h_auto`) dialog unless given a definite height.
    const scrollViewportH = Math.min(maxBodyH, 580);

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
          .when(Boolean(this.rollbackPreview?.dispatchId), (el) =>
            el.child(
              v_flex()
                .id("pair-rollback-preview")
                .px(10)
                .py(7)
                .rounded(7)
                .bg("#f59e0b14")
                .border_1()
                .border_color("#f59e0b55")
                .gap(3)
                .child(
                  div()
                    .text_size(12)
                    .font_semibold()
                    .text_color("#f59e0b")
                    .child(
                      (() => {
                        const pv = this.rollbackPreview;
                        if (pv?.conflicts?.length) {
                          return tr("Rollback preview — conflicts found", "回滚预览 —— 发现冲突");
                        }
                        if (pv?.mode === "v2-discard-preview") return tr("Discard the isolated checkout", "丢弃隔离工作区");
                        if (pv?.mode === "v2-revert-preview") return tr("Create a revert commit", "生成撤销提交");
                        if (pv?.force) {
                          return tr(
                            "Force rollback preview — confirm to overwrite the full pre-dispatch snapshot",
                            "强制回滚预览 —— 再次确认才会覆盖完整快照",
                          );
                        }
                        return tr("Rollback preview — sub-authored patch", "回滚预览 —— 副手补丁反转");
                      })(),
                    ),
                )
                .child(
                  div()
                    .text_size(11.5)
                    .text_color(t.muted)
                    .child(
                      tr(
                        `Dispatch ${this.rollbackPreview?.dispatchId || "?"} (${this.rollbackPreview?.mode || "?"}) · ${this.rollbackPreview?.affectedFiles?.length || 0} file(s)${this.rollbackPreview?.affectedFiles?.length ? `: ${this.rollbackPreview.affectedFiles.join(", ")}` : ""}`,
                        `派发 ${this.rollbackPreview?.dispatchId || "?"}（${this.rollbackPreview?.mode || "?"}）· ${this.rollbackPreview?.affectedFiles?.length || 0} 个文件${this.rollbackPreview?.affectedFiles?.length ? `：${this.rollbackPreview.affectedFiles.join("、")}` : ""}`,
                      ),
                    ),
                )
                .children(
                  (this.rollbackPreview?.conflicts || [])
                    .slice(0, 3)
                    .map((c) => div().text_size(11).text_color("#ef4444").child(`✗ ${c}`)),
                )
                .children(
                  (this.rollbackPreview?.warnings || [])
                    .slice(0, 3)
                    .map((w) => div().text_size(11).text_color(t.dim).child(`⚠ ${w}`)),
                )
                .child(
                  h_flex()
                    .gap(6)
                    .pt(2)
                    .when(Boolean(this.rollbackPreview?.conflicts?.length) && !this.rollbackPreview?.mode?.startsWith("v2-"), (row) =>
                      // Conflict preview: Force & Dismiss, bound to the preview dispatch id.
                      row.child(
                        this.pill("pair-act-rb-force", tr("Force Rollback", "强制回滚"), true, (_e, cx) => {
                          this.doRollbackDispatch(cx, this.rollbackPreview?.dispatchId || null, true);
                        }, "#ef4444"),
                      ),
                    )
                    .when(
                      !this.rollbackPreview?.conflicts?.length && this.rollbackForceConfirmId === this.rollbackPreview?.dispatchId,
                      (row) =>
                        // Force preview awaiting its explicit second confirmation.
                        row.child(
                          this.pill("pair-act-rb-confirm", tr("Confirm Force Rollback", "确认强制回滚"), true, (_e, cx) => {
                            this.executeRollback(cx, this.rollbackPreview?.dispatchId || null, true);
                          }, "#ef4444"),
                        ),
                    )
                    .when(
                      !this.rollbackPreview?.conflicts?.length && this.rollbackForceConfirmId !== this.rollbackPreview?.dispatchId,
                      (row) =>
                        // Ordinary clean preview: Confirm writes, and only on click.
                        row.child(
                          this.pill("pair-act-rb-confirm", tr("Confirm Rollback", "确认回滚"), true, (_e, cx) => {
                            this.executeRollback(cx, this.rollbackPreview?.dispatchId || null, false);
                          }),
                        ),
                    )
                    .child(
                      this.pill("pair-act-rb-cancel", tr("Dismiss", "取消"), false, (_e, cx) => {
                        this.dismissRollbackPreview(cx);
                      }),
                    ),
                ),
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
                  )
                  .child(
                    this.toggleRow(
                      "pair-tg-reviewer",
                      tr("Independent Reviewer Agent", "开启独立审查员 Agent"),
                      tr("Bind a strictly read-only reviewer that audits sub-agent work and drives up to N fix rounds.", "额外绑定一只强制只读的审查员 Agent，自动审查副手产出并按轮次驱动返修。"),
                      this.reviewerEnabled,
                      (_e, cx) => { this.toggleReviewer(cx); },
                    ),
                  ),
              )
              .when(this.reviewerEnabled, (el) => el.child(renderReviewerConfigCard(this, t)))
              .when(usageRow !== null, (el) => el.child(usageRow))
              .when(historySection !== null, (el) => el.child(historySection))
          )
      )
      // Pinned footer: the action pills stay visible and clickable while the body scrolls.
      .child(
        h_flex()
          .flex_none()
          .w_full()
          .px(16)
          .pt(10)
          .pb(14)
          .border_t(1)
          .border_color(t.border)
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
