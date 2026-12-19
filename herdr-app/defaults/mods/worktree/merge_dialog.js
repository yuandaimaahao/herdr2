// Worktree Merge dialog controller: lets the user choose either a new agent
// (runtime, agent type, model, thinking effort) or an existing live agent in
// the main workspace to merge a child worktree back into the main workspace.

import { div, svg, image } from "gpui-kit";
import { v_flex, h_flex, InputState, TextareaState, Textarea } from "gpui-base";
import {
  run, exec, h2, spaces, agents, terminals, panes, knownAgents,
  closeOverlay, theme, settings, shared, setShared, notify, checking,
  window as appWindow,
} from "herdr";
import {
  normalizeCatalogMap, extractLiveAcpCatalog, mergeAgentCatalogs, needsCatalogFullProbe,
} from "@herdr/shared/agent_catalog.js";
import { formatModelCountBadge, renderModelDropdownPanel } from "@herdr/shared/model_picker.js";
import {
  ACP_ALIAS, effortLabels, normalizePath, samePath, folderBaseName,
  availablePresets, catalogForPreset, presetSupportsAcp,
  resolveMainWorkspaceAgents, resolveWorktreeAgents, buildWorktreeMergePrompt, buildNewAgentTabArgs,
} from "./merge_model.js";
import { renderMergeSummaryCard, renderMergeCleanupToggle } from "./merge_summary_ui.js";
import { withAlpha, runGit, statusBadgeMeta, mergeCleanupAgentsList } from "./merge_helpers.js";
import { enrichMergeGitInfoWithPaired, composePairedMergeExtraNote } from "@herdr/shared/harness_paired.js";

const CATALOG_CACHE_KEY = "handoff.agentCatalogByMachine";
const KNOWN_CACHE_KEY = "new-menu.agents";

const isZh = () => typeof settings === "function" && String(settings()?.language ?? "en").toLowerCase().startsWith("zh");
const tr = (en, zh) => (isZh() ? zh : en);


export class WorktreeMergeController {
  constructor(initialProps, cx) {
    this._cx = cx;
    this.props = initialProps ?? {};
    this.overlay = this.props.overlay ?? null;
    this.machine = typeof this.props.machine === "string" && this.props.machine.trim() ? this.props.machine.trim() : null;
    const machineKey = this.machine ?? "";

    this.worktreeSpaceId = this.props.worktreeSpaceId ?? null;
    this.worktreeName = String(this.props.worktreeName ?? "").trim();
    this.worktreeFolder = normalizePath(this.props.worktreeFolder);
    this.worktreeBranch = String(this.props.worktreeBranch ?? "").trim();
    this.mainSpaceId = this.props.mainSpaceId ?? null;
    this.mainSpaceName = String(this.props.mainSpaceName ?? "").trim();
    this.mainFolder = normalizePath(this.props.mainFolder);
    this.isTempWorktree = Boolean(this.props.isTempWorktree);
    this.preferredTargetAgent = String(this.props.preferredTargetAgent ?? this.props.mainAgentAddr ?? "").trim();
    this.mainAgentAddr = String(this.props.mainAgentAddr ?? this.props.preferredTargetAgent ?? "").trim() || null;
    this.subAgents = Array.isArray(this.props.subAgents) ? this.props.subAgents : [];
    this.wtHeadCommit = String(this.props.wtHeadCommit ?? "").trim();

    const rawBatch = Array.isArray(this.props.worktrees) ? this.props.worktrees : [];
    this.batchItems = rawBatch.map((w, idx) => {
      const folder = normalizePath(w?.worktreeFolder || w?.folder || "");
      const branch = String(w?.worktreeBranch || w?.branch || "").trim();
      const spaceId = w?.worktreeSpaceId ?? w?.spaceId ?? null;
      const name = String(w?.worktreeName || w?.label || branch || folderBaseName(folder) || `wt-${idx + 1}`).trim();
      const key = String(spaceId || folder || branch || `wt-${idx}`);
      return {
        key,
        worktreeSpaceId: spaceId,
        worktreeName: name,
        worktreeFolder: folder,
        worktreeBranch: branch,
        isSessionWorktree: Boolean(w?.isSessionWorktree),
        mergeStatus: w?.mergeStatus ?? null,
      };
    });
    this.isBatch = this.batchItems.length > 0;
    const unmergedKeys = this.batchItems.filter((it) => it.mergeStatus?.state !== "merged").map((it) => it.key);
    this.selectedBatchKeys = new Set(unmergedKeys.length > 0 ? unmergedKeys : this.batchItems.map((it) => it.key));

    this.handle = cx.focus_handle?.();
    this.handle?.focus?.();

    this.targetMode = this.preferredTargetAgent ? "existing" : "new"; // "new" | "existing"
    this.runtimeMode = "acp"; // "acp" | "cli"
    this.preset = "";
    this.model = "";
    this.effort = "";
    this.modelPickerOpen = false;
    this.showAllPresets = false;
    this.probingModels = false;
    this.selectedExisting = "";
    this.steerMode = false;
    this.cleanupAfterMerge = Boolean(this.props.cleanupAfterMerge);
    this.busy = false;
    this.error = "";
    this.isPairedHarness = false;

    this.gitInfo = {
      loading: !checking(),
      wtBranch: this.worktreeBranch,
      mainBranch: "",
      aheadCount: null,
      wtDirtyCount: null,
      mainDirtyCount: null,
    };

    this.knownList = Array.isArray(shared(KNOWN_CACHE_KEY)?.[machineKey]) ? shared(KNOWN_CACHE_KEY)[machineKey] : [];
    this.agentCatalog = mergeAgentCatalogs(
      shared(CATALOG_CACHE_KEY)?.[machineKey] ?? (machineKey ? null : shared("handoff.agentCatalog")) ?? {},
      extractLiveAcpCatalog(terminals(), machineKey, ACP_ALIAS),
    );

    this.customModelInput = InputState.new({
      value: "",
      placeholder: tr("Filter models or enter custom ID…", "筛选模型或输入自定义 ID…"),
    });
    this.customModelInput.on("change", (_e, icx) => icx?.notify?.());
    this.customModelInput.on("submit", (_e, icx) => {
      const val = String(this.customModelInput?.value?.() ?? "").trim();
      if (val) {
        this.selectModel(val);
        this.modelPickerOpen = false;
        icx?.notify?.();
      }
    });

    this.extraInput = TextareaState.new({
      value: "",
      placeholder: tr(
        "Optional extra instructions (e.g. squash commits, tests to run, conflict preferences)…",
        "可选：补充合入要求（如是否 squash、需运行的测试命令、冲突取舍偏好等）…",
      ),
    });
    this.extraInput.set_auto_grow(2, 4);
    this.extraFocused = false;
    this.extraInput.on("focus", (_e, icx) => { this.extraFocused = true; this.modelPickerOpen = false; icx?.notify?.(); });
    this.extraInput.on("blur", (_e, icx) => { this.extraFocused = false; icx?.notify?.(); });
    this.extraInput.on("change", (_e, icx) => icx?.notify?.());
    this.extraInput.on("submit", (e, icx) => {
      if (e?.ctrl || e?.meta) this.submit(icx);
    });

    this.ensurePresetSelected();
    this.syncExistingSelection();

    if (!checking()) {
      this.loadGitContext(cx);
      this.loadAgentsAndCatalog(cx, machineKey);
    }
  }

  close() {
    if (this.overlay) closeOverlay(this.overlay);
  }

  resolveMainSpace() {
    const allSpaces = typeof spaces === "function" ? spaces() : [];
    if (this.mainSpaceId) {
      const exact = allSpaces.find((s) => s.id === this.mainSpaceId);
      if (exact) return exact;
    }
    if (this.mainFolder) {
      const byFolder = allSpaces.find((s) => (
        s.id !== this.worktreeSpaceId
        && ((typeof s.machine === "string" && s.machine.trim() ? s.machine.trim() : null) === this.machine)
        && samePath(s.folder, this.mainFolder)
      ));
      if (byFolder) return byFolder;
    }
    return null;
  }

  mainWorkspaceAgents() {
    const mainSp = this.resolveMainSpace();
    return resolveMainWorkspaceAgents({
      mainSpaceId: mainSp?.id ?? this.mainSpaceId,
      mainFolder: this.mainFolder || mainSp?.folder || "",
      worktreeFolder: this.worktreeFolder,
      worktreeSpaceId: this.worktreeSpaceId,
      machine: this.machine,
      agentsList: typeof agents === "function" ? agents() : [],
      terminalsList: typeof terminals === "function" ? terminals() : [],
      panesList: typeof panes === "function" ? panes() : [],
      spacesList: typeof spaces === "function" ? spaces() : [],
    });
  }

  syncExistingSelection() {
    const list = this.mainWorkspaceAgents();
    if (list.length === 0) {
      this.selectedExisting = "";
      return list;
    }
    if (this.preferredTargetAgent && list.some((a) => a.address === this.preferredTargetAgent) && !this.selectedExisting) {
      this.selectedExisting = this.preferredTargetAgent;
      return list;
    }
    if (!this.selectedExisting || !list.some((a) => a.address === this.selectedExisting)) {
      this.selectedExisting = list[0].address;
    }
    return list;
  }

  ensurePresetSelected() {
    const { installed, all } = availablePresets(this.knownList);
    const pool = installed.length > 0 ? installed : all;
    if (!this.preset || !all.some((p) => p.key === this.preset)) {
      this.preset = pool[0]?.key || "claude";
    }
    if (this.runtimeMode === "acp" && !presetSupportsAcp(this.preset)) {
      this.runtimeMode = "cli";
    }
  }

  chosenPreset() {
    const { all } = availablePresets(this.knownList);
    return all.find((p) => p.key === this.preset) ?? all[0] ?? null;
  }

  selectPreset(nextKey) {
    if (this.preset === nextKey) return;
    this.preset = nextKey;
    this.model = "";
    this.effort = "";
    this.modelPickerOpen = false;
    this.customModelInput?.set_value?.("");
    if (this.runtimeMode === "acp" && !presetSupportsAcp(nextKey)) {
      this.runtimeMode = "cli";
    }
  }

  selectModel(nextModel) {
    this.model = String(nextModel ?? "").trim();
    this.customModelInput?.set_value?.("");
    const cat = catalogForPreset(this.agentCatalog, this.preset, this.model);
    if (this.effort && !cat.efforts.includes(this.effort)) {
      this.effort = "";
    }
  }

  loadGitContext(cx) {
    cx.spawn(async (tcx) => {
      try {
        const wtSpace = this.worktreeSpaceId
          ? (spaces().find((s) => s.id === this.worktreeSpaceId) ?? null)
          : null;
        if (!this.worktreeFolder && wtSpace?.folder) {
          this.worktreeFolder = normalizePath(wtSpace.folder);
        }
        if (this.worktreeFolder) {
          const [topRes, commonRes, wtHead, wtStatus] = await Promise.all([
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--show-toplevel"], this.machine),
            runGit(this.worktreeFolder, ["rev-parse", "--path-format=absolute", "--git-common-dir"], this.machine),
            runGit(this.worktreeFolder, ["symbolic-ref", "--short", "-q", "HEAD"], this.machine),
            runGit(this.worktreeFolder, ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], this.machine),
          ]);
          if (topRes.ok && topRes.out) this.worktreeFolder = normalizePath(topRes.out);
          if (!this.mainFolder && commonRes.ok && commonRes.out) {
            const c = normalizePath(commonRes.out);
            this.mainFolder = c.endsWith("/.git") ? c.slice(0, -5) : c;
          }
          if (wtHead.ok && wtHead.out) {
            this.worktreeBranch = wtHead.out;
            this.gitInfo.wtBranch = wtHead.out;
          }
          if (wtStatus.ok) {
            this.gitInfo.wtDirtyCount = wtStatus.out ? wtStatus.out.split("\n").filter(Boolean).length : 0;
          }
        }
        const mainSp = this.resolveMainSpace();
        if (mainSp) {
          this.mainSpaceId = mainSp.id;
          if (!this.mainSpaceName) this.mainSpaceName = mainSp.name || folderBaseName(mainSp.folder);
          if (!this.mainFolder && mainSp.folder) this.mainFolder = normalizePath(mainSp.folder);
        }
        if (this.mainFolder) {
          if (!this.mainSpaceName) this.mainSpaceName = folderBaseName(this.mainFolder);
          const [mainHead, mainStatus] = await Promise.all([
            runGit(this.mainFolder, ["symbolic-ref", "--short", "-q", "HEAD"], this.machine),
            runGit(this.mainFolder, ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"], this.machine),
          ]);
          if (mainHead.ok && mainHead.out) this.gitInfo.mainBranch = mainHead.out;
          if (mainStatus.ok) {
            this.gitInfo.mainDirtyCount = mainStatus.out ? mainStatus.out.split("\n").filter(Boolean).length : 0;
          }
          if (this.worktreeBranch && this.gitInfo.mainBranch) {
            const ahead = await runGit(
              this.mainFolder,
              ["rev-list", "--count", `${this.gitInfo.mainBranch}..${this.worktreeBranch}`],
              this.machine,
            );
            if (ahead.ok && /^\d+$/.test(ahead.out)) {
              this.gitInfo.aheadCount = Number.parseInt(ahead.out, 10);
            }
          }
          if (typeof enrichMergeGitInfoWithPaired === "function") {
            this.isPairedHarness = await enrichMergeGitInfoWithPaired(this.gitInfo, this.mainFolder, this.worktreeFolder, this.machine, exec);
          }
        }
      } catch {}
      this.gitInfo.loading = false;
      tcx?.notify?.();
    });
  }

  loadAgentsAndCatalog(cx, machineKey) {
    cx.spawn(async (tcx) => {
      try {
        const res = await knownAgents({ on: this.machine || undefined });
        if (Array.isArray(res) && res.length > 0) {
          this.knownList = res;
          setShared(KNOWN_CACHE_KEY, { ...(shared(KNOWN_CACHE_KEY) ?? {}), [machineKey]: res });
          this.ensurePresetSelected();
          tcx?.notify?.();
        }
      } catch {}
    });

    cx.spawn(async (tcx) => {
      try {
        const mergeSnapshot = (snap) => mergeAgentCatalogs(
          normalizeCatalogMap(snap?.agents, ACP_ALIAS),
          extractLiveAcpCatalog(terminals(), machineKey, ACP_ALIAS),
        );
        const saveCatalog = (cat) => {
          if (!cat || Object.keys(cat).length === 0) return;
          this.agentCatalog = cat;
          setShared(CATALOG_CACHE_KEY, { ...(shared(CATALOG_CACHE_KEY) ?? {}), [machineKey]: cat });
          tcx?.notify?.();
        };
        const onArgs = this.machine ? ["--on", this.machine] : [];
        const res = await h2(["drove", "probe", "--json", ...onArgs], { timeout: 15000 });
        if (res?.code === 0 && res.stdout) {
          const parsed = JSON.parse(res.stdout);
          const snap = Array.isArray(parsed?.agents) ? parsed : parsed?.agents;
          saveCatalog(mergeSnapshot(snap));
          if (needsCatalogFullProbe(snap, this.agentCatalog) && !checking()) {
            this.probingModels = true;
            tcx?.notify?.();
            try {
              const refresh = await h2(["drove", "probe", "--refresh", "--json", ...onArgs], { timeout: 90000 }).catch(() => null);
              if (refresh?.code === 0 && refresh.stdout) {
                const freshParsed = JSON.parse(refresh.stdout);
                saveCatalog(mergeSnapshot(Array.isArray(freshParsed?.agents) ? freshParsed : freshParsed?.agents));
              }
            } finally {
              this.probingModels = false;
              tcx?.notify?.();
            }
          }
        }
      } catch {}
    });
  }

  selectedBatchItems() {
    return this.batchItems.filter((it) => this.selectedBatchKeys.has(it.key));
  }

  worktreeCleanupAgents(excludeAddresses = []) {
    const resolved = resolveWorktreeAgents({
      worktreeSpaceId: this.isBatch ? null : this.worktreeSpaceId,
      worktreeFolder: this.isBatch ? "" : this.worktreeFolder,
      worktrees: this.isBatch ? this.selectedBatchItems() : null,
      machine: this.machine,
      agentsList: typeof agents === "function" ? agents() : [],
      terminalsList: typeof terminals === "function" ? terminals() : [],
      panesList: typeof panes === "function" ? panes() : [],
      spacesList: typeof spaces === "function" ? spaces() : [],
      excludeAddresses,
    });
    return mergeCleanupAgentsList({
      isBatch: this.isBatch,
      isTempWorktree: this.isTempWorktree,
      subAgents: this.subAgents,
      resolvedAgents: resolved,
      excludeAddresses,
    });
  }

  canSubmit() {
    if (this.busy) return false;
    if (this.isBatch && this.selectedBatchItems().length === 0) return false;
    if (this.targetMode === "existing") {
      const list = this.mainWorkspaceAgents();
      return Boolean(this.selectedExisting && list.some((a) => a.address === this.selectedExisting));
    }
    return Boolean(this.chosenPreset() && (this.resolveMainSpace() || this.mainFolder));
  }

  submit(cx) {
    if (!this.canSubmit()) return;
    this.error = "";
    const wtBranch = this.worktreeBranch || this.gitInfo.wtBranch || "";
    const mainBranch = this.gitInfo.mainBranch || "";
    const selectedBatch = this.isBatch ? this.selectedBatchItems() : [];
    const wtLabel = this.isBatch
      ? tr(`${selectedBatch.length} worktrees`, `${selectedBatch.length} 个子 Worktree`)
      : (this.worktreeName || wtBranch || folderBaseName(this.worktreeFolder) || "worktree");
    const mainSp = this.resolveMainSpace();
    const mainFolder = this.mainFolder || normalizePath(mainSp?.folder);
    const mainLabel = mainSp?.name || this.mainSpaceName || folderBaseName(mainFolder) || tr("Main workspace", "主工作区");
    const excludeAddrs = this.targetMode === "existing" && this.selectedExisting ? [this.selectedExisting] : [];
    const cleanupAgents = this.worktreeCleanupAgents(excludeAddrs);

    const combinedExtraNote = typeof composePairedMergeExtraNote === "function"
      ? composePairedMergeExtraNote({ isPairedHarness: this.isPairedHarness, mainFolder, worktreeFolder: this.worktreeFolder, cleanupAfterMerge: this.cleanupAfterMerge, rawExtraNote: this.extraInput?.value?.(), isZh: isZh() })
      : String(this.extraInput?.value?.() ?? "");

    const prompt = buildWorktreeMergePrompt({
      worktreeBranch: wtBranch,
      worktreeFolder: this.worktreeFolder,
      worktreeName: wtLabel,
      worktreeSpaceId: this.worktreeSpaceId,
      worktrees: this.isBatch ? selectedBatch : null,
      cleanupAgents,
      mainFolder,
      mainBranch,
      cleanupAfterMerge: this.cleanupAfterMerge,
      isTempWorktree: this.isTempWorktree,
      mainAgentAddr: this.mainAgentAddr,
      wtHeadCommit: this.wtHeadCommit,
      extraNote: combinedExtraNote,
      isZh: isZh(),
    });

    if (this.targetMode === "existing") {
      const list = this.mainWorkspaceAgents();
      const target = list.find((a) => a.address === this.selectedExisting);
      if (!target) {
        this.error = tr("Selected agent is no longer available.", "所选智能体已不可用，请重新选择或新建智能体。");
        cx?.notify?.();
        return;
      }
      const steer = Boolean(this.steerMode && target.kind === "acp" && target.working);
      this.busy = true;
      cx?.notify?.();
      const spawner = cx?.spawn ? cx : this._cx;
      const runSend = async (tcx) => {
        try {
          const args = ["send", "--json", ...(steer ? ["--steer"] : []), target.address, prompt];
          const res = await h2(args, { timeout: 20000 });
          if (res?.code !== 0) {
            let msg = (res?.stderr || res?.stdout || tr("Failed to send merge task", "发送合入任务失败")).trim();
            try {
              const parsed = JSON.parse(res?.stderr || res?.stdout || "{}");
              if (parsed?.error?.message) msg = parsed.error.message;
            } catch {}
            this.error = msg;
            this.busy = false;
            tcx?.notify?.();
            return;
          }
          run("agent.focus", { terminal: target.address });
          notify({
            title: tr(`Merge task sent to ${target.displayName}`, `已向 ${target.displayName} 发送合入任务`),
            body: tr(`Merging "${wtLabel}" into ${mainLabel}`, `正在主工作区 ${mainLabel} 合入「${wtLabel}」`),
            level: "info",
            action: { name: "agent.focus", args: { terminal: target.address } },
          });
          this.busy = false;
          this.close();
        } catch (err) {
          this.error = String(err?.message ?? err ?? "");
          this.busy = false;
          tcx?.notify?.();
        }
      };
      if (spawner?.spawn) spawner.spawn(runSend);
      else runSend(cx);
      return;
    }

    const preset = this.chosenPreset();
    if (!preset) {
      this.error = tr("Please select an agent type.", "请选择智能体类型。");
      cx?.notify?.();
      return;
    }

    const launchInSpace = (spaceId, notifyCx) => {
      const built = buildNewAgentTabArgs({
        mainSpaceId: spaceId,
        mainFolder,
        preset,
        runtimeMode: this.runtimeMode,
        agentCatalog: this.agentCatalog,
        model: this.model,
        effort: this.effort,
        prompt,
        worktreeName: wtLabel,
        worktreeBranch: wtBranch,
        batchCount: this.isBatch ? selectedBatch.length : 0,
        isZh: isZh(),
      });
      if (!built) {
        this.error = tr("Could not build agent launch command.", "无法构造智能体启动参数。");
        this.busy = false;
        notifyCx?.notify?.();
        return;
      }
      if (spaceId) run("space.select", { id: spaceId });
      run("tab.new", built.args);
      notify({
        title: tr(`Started ${preset.label} to merge "${wtLabel}"`, `已在主工作区启动 ${preset.label} 执行合入`),
        body: tr(`Merging "${wtLabel}" into ${mainLabel}`, `目标主工作区：${mainLabel} ← ${wtLabel}`),
        level: "info",
      });
      this.busy = false;
      this.close();
    };

    if (mainSp?.id) {
      launchInSpace(mainSp.id, cx);
      return;
    }

    // Main checkout isn't open as a space yet: open it first, then start the merge agent inside it.
    this.busy = true;
    cx?.notify?.();
    const spawner = cx?.spawn ? cx : this._cx;
    const createAndLaunch = async (tcx) => {
      try {
        run("space.new", { folder: mainFolder, machine: this.machine ?? "", focus: true });
        let foundId = null;
        for (let i = 0; i < 30; i++) {
          const sp = this.resolveMainSpace();
          if (sp?.id) {
            foundId = sp.id;
            break;
          }
          if (typeof tcx?.sleep === "function") await tcx.sleep(40);
          else break;
        }
        launchInSpace(foundId, tcx);
      } catch (err) {
        this.error = String(err?.message ?? err ?? "");
        this.busy = false;
        tcx?.notify?.();
      }
    };
    if (spawner?.spawn) spawner.spawn(createAndLaunch);
    else createAndLaunch(cx);
  }

  chip(t, id, label, active, onClick, accentColor, disabled = false) {
    return h_flex()
      .id(id)
      .h(26)
      .px(10)
      .gap(5)
      .flex_none()
      .items_center()
      .rounded(6)
      .border_1()
      .border_color(active ? accentColor : t.border)
      .bg(active ? (withAlpha(accentColor, "1f") ?? t.selected ?? t.raised) : t.raised)
      .text_size(11.5)
      .when(active, (el) => el.font_semibold())
      .text_color(disabled ? t.dim : (active ? t.foreground : t.muted))
      .when(!disabled, (el) => el
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => {
          cx.stop_propagation();
          onClick();
          cx.notify();
        }))
      .child(label);
  }

  render(cx) {
    const t = theme();
    const accent = t.accent ?? "#3b82f6";
    const mainSp = this.resolveMainSpace();
    const existingList = this.syncExistingSelection();
    const { installed, others, all } = availablePresets(this.knownList);
    const visiblePresets = (installed.length > 0 && !this.showAllPresets) ? installed : all;
    const presetObj = this.chosenPreset();
    const presetCanAcp = presetSupportsAcp(presetObj?.key);
    const presetCat = catalogForPreset(this.agentCatalog, presetObj?.key, this.model);
    const effLabels = effortLabels(tr);

    const wtBranch = this.worktreeBranch || this.gitInfo.wtBranch || "";
    const wtLabel = this.worktreeName || wtBranch || folderBaseName(this.worktreeFolder) || "worktree";
    const mainFolder = this.mainFolder || normalizePath(mainSp?.folder);
    const mainLabel = mainSp?.name || this.mainSpaceName || folderBaseName(mainFolder) || tr("Main workspace", "主工作区");
    const mainBranch = this.gitInfo.mainBranch || "";

    const rawWinH = typeof appWindow === "function" ? Number(appWindow()?.height) : 0;
    const maxOverlayH = rawWinH > 200 ? Math.floor(rawWinH * 0.85) : 0;
    const canGo = this.canSubmit();
    const mono = (typeof settings === "function" ? settings()?.font_family : null) ?? "JetBrains Mono";
    const sectionLabel = (txt) => div().w_full().min_w(0).text_size(11).font_medium().text_color(t.dim).child(txt);

    const selectedExistingObj = existingList.find((a) => a.address === this.selectedExisting) ?? null;

    const modelTriggerLabel = this.model
      ? this.model
      : (presetCat.defaultModel
          ? `${tr("Default", "默认")} (${presetCat.defaultModel})`
          : tr("Default (agent choice)", "默认（跟随 Agent 配置）"));
    const modelCountText = formatModelCountBadge({
      total: presetCat.models.length,
      loading: this.probingModels,
      tr,
    });

    const excludeAddrs = this.targetMode === "existing" && this.selectedExisting ? [this.selectedExisting] : [];
    const cleanupAgents = this.worktreeCleanupAgents(excludeAddrs);
    const batchItemsWithCounts = this.isBatch
      ? this.batchItems.map((it) => ({
          ...it,
          agentCount: resolveWorktreeAgents({
            worktreeSpaceId: it.worktreeSpaceId,
            worktreeFolder: it.worktreeFolder,
            machine: this.machine,
            agentsList: typeof agents === "function" ? agents() : [],
            terminalsList: typeof terminals === "function" ? terminals() : [],
            panesList: typeof panes === "function" ? panes() : [],
            spacesList: typeof spaces === "function" ? spaces() : [],
            excludeAddresses: excludeAddrs,
          }).length,
        }))
      : [];

    const bodyContent = v_flex()
      .w_full()
      .min_w(0)
      .gap(12)
      // 1. Source worktree(s) -> Target main workspace summary card
      .child(renderMergeSummaryCard(t, {
        isBatch: this.isBatch,
        batchItems: batchItemsWithCounts,
        selectedKeys: this.selectedBatchKeys,
        onToggleBatchItem: (key) => {
          if (this.selectedBatchKeys.has(key)) this.selectedBatchKeys.delete(key);
          else this.selectedBatchKeys.add(key);
        },
        onSelectAllBatch: (selectAll) => {
          if (selectAll) this.selectedBatchKeys = new Set(this.batchItems.map((it) => it.key));
          else this.selectedBatchKeys = new Set();
        },
        wtLabel,
        worktreeFolder: this.worktreeFolder,
        mainLabel,
        mainFolder,
        mainBranch,
        gitInfo: this.gitInfo,
        accent,
        tr,
        withAlpha,
      }))
      // 2. Execution target switcher: New Agent in Main vs Existing Main Agent
      .child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(6)
          .child(sectionLabel(tr("Execution agent (runs in main workspace)", "执行合入的智能体（在主工作区运行）")))
          .child(
            h_flex()
              .w_full()
              .gap(6)
              .child(
                h_flex()
                  .id("wt-merge-mode-new")
                  .flex_1()
                  .h(30)
                  .px(10)
                  .gap(6)
                  .items_center()
                  .justify_center()
                  .rounded(7)
                  .border_1()
                  .border_color(this.targetMode === "new" ? accent : t.border)
                  .bg(this.targetMode === "new" ? (withAlpha(accent, "1f") ?? t.selected ?? t.raised) : t.raised)
                  .text_size(11.8)
                  .when(this.targetMode === "new", (el) => el.font_semibold())
                  .text_color(this.targetMode === "new" ? t.foreground : t.muted)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                  .on_click((_e, evCx) => {
                    evCx.stop_propagation();
                    this.targetMode = "new";
                    this.error = "";
                    evCx.notify();
                  })
                  .child(tr("New Agent in Main", "主工作区新建智能体")),
              )
              .child(
                h_flex()
                  .id("wt-merge-mode-existing")
                  .flex_1()
                  .h(30)
                  .px(10)
                  .gap(6)
                  .items_center()
                  .justify_center()
                  .rounded(7)
                  .border_1()
                  .border_color(this.targetMode === "existing" ? accent : t.border)
                  .bg(this.targetMode === "existing" ? (withAlpha(accent, "1f") ?? t.selected ?? t.raised) : t.raised)
                  .text_size(11.8)
                  .when(this.targetMode === "existing", (el) => el.font_semibold())
                  .text_color(this.targetMode === "existing" ? t.foreground : t.muted)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                  .on_click((_e, evCx) => {
                    evCx.stop_propagation();
                    this.targetMode = "existing";
                    this.modelPickerOpen = false;
                    this.error = "";
                    this.syncExistingSelection();
                    evCx.notify();
                  })
                  .child(tr("Existing Main Agent", "主工作区已有智能体"))
                  .child(
                    div().px(5).py(0.5).rounded(999).bg(t.background).text_size(10).text_color(existingList.length > 0 ? accent : t.dim)
                      .child(String(existingList.length)),
                  ),
              ),
          ),
      )
      // 3A. New agent configuration: Agent Type, Runtime, Model, Thinking Effort
      .when(this.targetMode === "new", (el) => el
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(6)
            .child(
              h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(sectionLabel(tr("Agent type & runtime", "智能体类型与运行模式")))
                .child(
                  h_flex()
                    .flex_none()
                    .gap(4)
                    .items_center()
                    .child(this.chip(t, "wt-merge-rt-acp", "ACP", this.runtimeMode === "acp" && presetCanAcp, () => {
                      if (presetCanAcp) this.runtimeMode = "acp";
                    }, accent, !presetCanAcp))
                    .child(this.chip(t, "wt-merge-rt-cli", tr("CLI", "终端"), this.runtimeMode === "cli" || !presetCanAcp, () => {
                      this.runtimeMode = "cli";
                    }, accent)),
                ),
            )
            .child(
              h_flex()
                .id("wt-merge-presets")
                .w_full()
                .min_w(0)
                .gap(5)
                .flex_wrap()
                .children(
                  visiblePresets.map((p) => {
                    const active = this.preset === p.key;
                    const pic = p.icon
                      ? (p.tint ? svg(p.icon).size(13).flex_none().text_color(t.foreground) : image(p.icon).w(13).h(13).flex_none())
                      : null;
                    return h_flex()
                      .id(`wt-merge-preset-${p.key}`)
                      .h(26)
                      .px(9)
                      .gap(5)
                      .flex_none()
                      .items_center()
                      .rounded(6)
                      .border_1()
                      .border_color(active ? accent : t.border)
                      .bg(active ? (withAlpha(accent, "1f") ?? t.selected ?? t.raised) : t.raised)
                      .text_size(11.5)
                      .when(active, (n) => n.font_semibold())
                      .text_color(active ? t.foreground : t.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover).text_color(t.foreground))
                      .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                      .on_click((_e, evCx) => {
                        evCx.stop_propagation();
                        this.selectPreset(p.key);
                        evCx.notify();
                      })
                      .when(Boolean(pic), (n) => n.child(pic))
                      .child(p.label);
                  }),
                )
                .when(installed.length > 0 && others.length > 0, (wrap) => wrap.child(
                  div()
                    .id("wt-merge-show-all-presets")
                    .h(26)
                    .px(8)
                    .flex()
                    .items_center()
                    .rounded(6)
                    .text_size(11)
                    .text_color(t.dim)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover).text_color(t.foreground))
                    .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                    .on_click((_e, evCx) => {
                      evCx.stop_propagation();
                      this.showAllPresets = !this.showAllPresets;
                      evCx.notify();
                    })
                    .child(this.showAllPresets ? tr("Installed only", "仅显示已安装") : tr(`More (+${others.length})`, `更多 (+${others.length})`)),
                )),
            ),
        )
        // Model selector
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(5)
            .child(
              h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(sectionLabel(tr("Model", "模型类型")))
                .when(Boolean(modelCountText), (h) => h.child(div().text_size(10.5).text_color(t.dim).child(modelCountText))),
            )
            .child(
              h_flex()
                .id("wt-merge-model-trigger")
                .w_full()
                .min_w(0)
                .h(30)
                .px(10)
                .gap(8)
                .items_center()
                .justify_between()
                .rounded(7)
                .bg(t.raised)
                .border_1()
                .border_color(this.modelPickerOpen ? accent : t.border)
                .text_size(12)
                .text_color(this.model ? t.foreground : t.muted)
                .cursor_pointer()
                .hover((s) => s.bg(t.hover).text_color(t.foreground))
                .tooltip(modelTriggerLabel)
                .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                .on_click((_e, evCx) => {
                  evCx.stop_propagation();
                  this.modelPickerOpen = !this.modelPickerOpen;
                  if (this.modelPickerOpen) this.customModelInput?.focus?.();
                  evCx.notify();
                })
                .child(div().flex_1().min_w(0).truncate().child(modelTriggerLabel))
                .child(svg(`mods/workspace-chrome/chevron-${this.modelPickerOpen ? "down" : "right"}.svg`).size(12).flex_none().text_color(t.dim)),
            )
            .when(this.modelPickerOpen, (panel) => panel.child(
              renderModelDropdownPanel(t, {
                idPrefix: "wt-merge-model",
                value: this.model,
                models: presetCat.models,
                defaultModel: presetCat.defaultModel,
                accent,
                customInput: this.customModelInput,
                onPick: (val) => {
                  this.selectModel(val);
                  this.modelPickerOpen = false;
                },
                maxListHeight: 190,
                loading: this.probingModels,
                tr,
                withAlpha,
              }),
            )),
        )
        // Thinking effort chips
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(5)
            .child(sectionLabel(tr("Thinking effort", "思考强度")))
            .child(
              h_flex()
                .id("wt-merge-efforts")
                .w_full()
                .min_w(0)
                .gap(5)
                .flex_wrap()
                .child(this.chip(t, "wt-merge-eff-default", effLabels[""], !this.effort, () => { this.effort = ""; }, accent))
                .children(
                  presetCat.efforts.map((eff) => this.chip(
                    t,
                    `wt-merge-eff-${eff}`,
                    effLabels[eff] ?? eff,
                    this.effort === eff,
                    () => { this.effort = eff; },
                    accent,
                  )),
                ),
            ),
        ),
      )
      // 3B. Existing main workspace agent selector
      .when(this.targetMode === "existing", (el) => el
        .child(
          v_flex()
            .w_full()
            .min_w(0)
            .gap(6)
            .child(sectionLabel(tr(`Select an existing agent in "${mainLabel}"`, `选择主工作区「${mainLabel}」已有的智能体`)))
            .when(existingList.length === 0, (emptyEl) => emptyEl.child(
              v_flex()
                .id("wt-merge-existing-empty")
                .w_full()
                .px(12)
                .py(14)
                .gap(8)
                .items_center()
                .rounded(8)
                .bg(t.raised)
                .border_1()
                .border_color(t.border)
                .child(div().text_size(12).text_color(t.muted).child(tr(
                  `No live agents are currently running in "${mainLabel}".`,
                  `主工作区「${mainLabel}」当前没有运行中的智能体。`,
                )))
                .child(
                  div()
                    .id("wt-merge-switch-to-new")
                    .h(26)
                    .px(10)
                    .flex()
                    .items_center()
                    .rounded(6)
                    .bg(withAlpha(accent, "1f") ?? t.selected)
                    .border_1()
                    .border_color(accent)
                    .text_size(11.5)
                    .font_medium()
                    .text_color(t.foreground)
                    .cursor_pointer()
                    .hover((s) => s.bg(t.hover))
                    .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                    .on_click((_e, evCx) => {
                      evCx.stop_propagation();
                      this.targetMode = "new";
                      evCx.notify();
                    })
                    .child(tr("Switch to New Agent", "切换为主工作区新建智能体")),
                ),
            ))
            .when(existingList.length > 0, (listWrap) => listWrap.child(
              v_flex()
                .id("wt-merge-existing-list")
                .w_full()
                .max_h(190)
                .gap(4)
                .overflow_y_scrollbar()
                .children(
                  existingList.map((ag) => {
                    const picked = this.selectedExisting === ag.address;
                    const st = statusBadgeMeta(t, ag.status, tr);
                    const pic = ag.program?.icon
                      ? (ag.program.tint ? svg(ag.program.icon).size(14).flex_none().text_color(t.foreground) : image(ag.program.icon).w(14).h(14).flex_none())
                      : svg("mods/workspace-chrome/terminal.svg").size(13).flex_none().text_color(t.muted);
                    return h_flex()
                      .id(`wt-merge-existing-${ag.address}`)
                      .w_full()
                      .h(34)
                      .px(9)
                      .gap(7)
                      .flex_none()
                      .items_center()
                      .rounded(7)
                      .border_1()
                      .border_color(picked ? accent : t.border)
                      .bg(picked ? (withAlpha(accent, "1a") ?? t.selected ?? t.raised) : t.raised)
                      .cursor_pointer()
                      .hover((s) => s.bg(t.hover))
                      .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                      .on_click((_e, evCx) => {
                        evCx.stop_propagation();
                        this.selectedExisting = ag.address;
                        this.error = "";
                        evCx.notify();
                      })
                      .child(pic)
                      .child(div().flex_1().min_w(0).truncate().text_size(12).when(picked, (n) => n.font_semibold()).text_color(t.foreground).child(ag.displayName))
                      .child(
                        div().flex_none().px(4).py(0.5).rounded(4).bg(t.background).border_1().border_color(t.border)
                          .font_family(mono).text_size(9.5).text_color(t.dim).child(ag.shortId),
                      )
                      .child(
                        div().flex_none().px(4).py(0.5).rounded(4).bg(t.hover).text_size(9.5).text_color(t.dim)
                          .child(ag.kind === "acp" ? "ACP" : "CLI"),
                      )
                      .child(
                        div().flex_none().px(5).py(0.5).rounded(4).bg(withAlpha(st.color, "1f") ?? t.hover)
                          .text_size(9.5).font_medium().text_color(st.color).child(st.label),
                      )
                      .when(picked, (n) => n.child(svg("mods/workspace-chrome/check.svg").size(12).flex_none().text_color(accent)));
                  }),
                ),
            ))
            .when(Boolean(selectedExistingObj && selectedExistingObj.kind === "acp" && selectedExistingObj.working), (steerEl) => steerEl.child(
              h_flex()
                .id("wt-merge-steer-toggle")
                .px(9)
                .py(6)
                .gap(8)
                .items_center()
                .rounded(7)
                .bg(t.raised)
                .border_1()
                .border_color(this.steerMode ? accent : t.border)
                .cursor_pointer()
                .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                .on_click((_e, evCx) => {
                  evCx.stop_propagation();
                  this.steerMode = !this.steerMode;
                  evCx.notify();
                })
                .child(
                  div().size(14).flex_none().rounded(4).border_1().border_color(this.steerMode ? accent : t.input)
                    .bg(this.steerMode ? accent : t.background).flex().items_center().justify_center()
                    .text_size(9.5).font_bold().text_color("#ffffff").child(this.steerMode ? "✓" : ""),
                )
                .child(div().flex_1().text_size(11.5).text_color(t.muted).child(tr(
                  "Agent is currently working — interrupt/steer immediately instead of queueing",
                  "该智能体正在运行中 — 勾选后立即插队发送（否则自动排队）",
                ))),
            )),
        ),
      )
      // 4. Cleanup option + Extra instructions
      .child(renderMergeCleanupToggle(t, {
        cleanupAfterMerge: this.cleanupAfterMerge,
        cleanupAgents,
        onToggle: () => { this.cleanupAfterMerge = !this.cleanupAfterMerge; },
        accent,
        tr,
      }))
      .child(
        v_flex()
          .w_full()
          .min_w(0)
          .gap(5)
          .child(sectionLabel(tr("Additional instructions (optional)", "补充合入说明（可选）")))
          .child(
            Textarea.new(this.extraInput)
              .id("wt-merge-extra-input")
              .w_full()
              .px(9)
              .py(7)
              .rounded(7)
              .border_1()
              .border_color(this.extraFocused ? accent : (t.input ?? t.border))
              .bg(t.background)
              .text_size(12)
              .text_color(t.foreground),
          ),
      )
      .when(Boolean(this.error), (el) => el.child(
        div().w_full().px(9).py(6).rounded(6).bg("#ef44441a").border_1().border_color("#ef444455")
          .text_size(11.5).text_color("#ef4444").child(this.error),
      ));

    const submitText = this.busy
      ? tr("Working…", "处理中…")
      : (this.targetMode === "existing"
          ? tr("Send Merge Task", "发送合入任务")
          : tr("Start Agent & Merge", "启动智能体并合入"));

    return v_flex()
      .id("wt-merge-dialog")
      .when(Boolean(this.handle), (el) => el.track_focus(this.handle))
      .size_full()
      .min_h(0)
      .p(16)
      .gap(12)
      .bg(t.popover)
      .text_size(12.5)
      .on_mouse_down("left", (_e, evCx) => {
        if (this.modelPickerOpen) {
          this.modelPickerOpen = false;
          evCx?.notify?.();
        }
      })
      .on_key_down((e, evCx) => {
        if (e?.key === "escape") {
          evCx?.stop_propagation?.();
          if (this.modelPickerOpen) {
            this.modelPickerOpen = false;
            evCx?.notify?.();
          } else {
            this.close();
          }
        } else if (e?.key === "enter" && (e?.modifiers?.control || e?.modifiers?.platform)) {
          evCx?.stop_propagation?.();
          this.submit(evCx);
        }
      })
      // Header
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .pb(8)
          .gap(8)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(t.border)
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(svg("mods/workspace-chrome/branch.svg").size(15).flex_none().text_color(accent))
              .child(div().text_size(14.5).font_semibold().text_color(t.foreground).child(
                this.isBatch
                  ? tr("Merge All Worktrees", "合入全部 Worktree")
                  : tr("Merge Worktree", "合入 Worktree"),
              )),
          )
          .child(
            div()
              .id("wt-merge-close")
              .size(24)
              .flex()
              .items_center()
              .justify_center()
              .rounded(5)
              .text_color(t.dim)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_click(() => this.close())
              .child(svg("mods/pane/close.svg").size(12)),
          ),
      )
      // Scrollable body
      .child(
        v_flex()
          .id("wt-merge-scroll")
          .flex_1()
          .min_h(0)
          .when(maxOverlayH > 0, (el) => el.max_h(Math.max(240, maxOverlayH - 120)))
          .overflow_y_scrollbar()
          .child(bodyContent),
      )
      // Footer
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .pt(8)
          .gap(8)
          .items_center()
          .justify_between()
          .border_t(1)
          .border_color(t.border)
          .child(div().text_size(11).text_color(t.dim).child(tr("Ctrl/⌘+↵ confirm · Esc close", "Ctrl/⌘+↵ 确认 · Esc 关闭")))
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(
                div()
                  .id("wt-merge-cancel")
                  .h(30)
                  .px(13)
                  .flex()
                  .items_center()
                  .rounded(6)
                  .bg(t.raised)
                  .border_1()
                  .border_color(t.border)
                  .text_size(12)
                  .text_color(t.muted)
                  .cursor_pointer()
                  .hover((s) => s.bg(t.hover).text_color(t.foreground))
                  .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                  .on_click((_e, evCx) => {
                    evCx.stop_propagation();
                    this.close();
                  })
                  .child(tr("Cancel", "取消")),
              )
              .child(
                div()
                  .id("wt-merge-submit")
                  .h(30)
                  .px(14)
                  .flex()
                  .items_center()
                  .rounded(6)
                  .bg(canGo ? accent : t.raised)
                  .border_1()
                  .border_color(canGo ? accent : t.border)
                  .text_size(12)
                  .font_semibold()
                  .text_color(canGo ? "#ffffff" : t.dim)
                  .when(canGo, (el) => el.cursor_pointer().hover((s) => s.opacity(0.92)))
                  .on_mouse_down("left", (_e, evCx) => evCx.stop_propagation())
                  .on_click((_e, evCx) => {
                    evCx.stop_propagation();
                    this.submit(evCx);
                  })
                  .child(submitText),
              ),
          ),
      );
  }
}
