import { hc, run, updates, settings, appHome, writeTextFile, notify, checking } from "herdr";
import { I } from "../catalog.js";

export const droveActionsMethods = {
  droveArgs(base) {
    return this.droveMachine ? [...base, "--on", this.droveMachine] : base;
  },

  async droveHcJson(args, opts) {
    if (typeof checking === "function" && checking()) return null;
    const localOnly = Boolean(opts?.local);
    const cmd = [...(localOnly ? args : this.droveArgs(args)), "--json"];
    const hcOpts = opts && "timeout" in opts ? { timeout: opts.timeout } : undefined;
    const r = hcOpts ? await hc(cmd, hcOpts) : await hc(cmd);
    let parsed = null;
    try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code !== 0) {
      throw new Error(parsed?.error?.message || parsed?.message || (r.stderr || r.stdout || "Drove command failed.").trim());
    }
    return parsed;
  },

  async droveCallWithJsonFile(args, payload, opts) {
    if (typeof checking === "function" && checking()) return null;
    const reqPath = `${appHome()}/.drove-req-${Date.now()}-${Math.random().toString(36).slice(2, 7)}.json`;
    await writeTextFile(reqPath, JSON.stringify(payload), null);
    return this.droveHcJson([...args, "--file", reqPath, "--consume"], opts);
  },

  async aiHcJson(args) {
    if (typeof checking === "function" && checking()) return null;
    const r = await hc([...args, "--json"]);
    let parsed = null;
    try { parsed = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code !== 0) {
      throw new Error(parsed?.error?.message || parsed?.message || (r.stderr || r.stdout || "AI command failed.").trim());
    }
    return parsed;
  },

  async aiCallWithJsonFile(args, payload) {
    if (typeof checking === "function" && checking()) return null;
    const reqPath = `${appHome()}/.ai-req-${Date.now()}-${Math.random().toString(36).slice(2, 7)}.json`;
    await writeTextFile(reqPath, JSON.stringify(payload), null);
    return this.aiHcJson([...args, "--file", reqPath, "--consume"]);
  },

  syncDroveInputs(data) {
    const cfg = data?.config ?? {};
    this.droveMagpieUrlInput.set_value(cfg.magpie?.gatewayUrl ?? "");
  },

  syncAiInputs(status) {
    this.droveUrlInput.set_value(status?.baseUrl ?? "");
    this.droveKeyInput.set_value("");
    this.droveKeyDirty = false;
  },

  async loadAi() {
    if (this.aiLoading || (typeof checking === "function" && checking())) return;
    this.aiLoading = true;
    this.aiError = null;
    try {
      const data = await this.aiHcJson(["ai", "status"]);
      this.aiStatus = data;
      this.aiModelsResult = null;
      this.syncAiInputs(data);
    } catch (e) {
      this.aiError = String(e?.message ?? e);
    } finally {
      this.aiLoading = false;
    }
  },

  saveAiPatch(patch, cx, syncInputs = false) {
    if (this.aiSaving) return;
    this.aiSaving = true;
    this.aiError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const next = await this.aiCallWithJsonFile(["ai", "settings-set"], patch);
        if (next) {
          this.aiStatus = next;
          if (syncInputs) this.syncAiInputs(next);
          if (patch && ("promptMode" in patch || "promptCacheEnabled" in patch || "model" in patch || "baseUrl" in patch)) {
            this.aiPromptProbeResult = null;
          }
          if (patch && ("baseUrl" in patch || "apiKey" in patch || "clearKey" in patch)) {
            this.aiTestResult = null;
            this.aiModelsResult = null;
          }
          if (this.section === "drove") {
            await this.loadDrove();
          } else {
            this.droveData = null;
          }
        }
      } catch (e) {
        this.aiError = String(e?.message ?? e);
        notify({ title: this.tr("AI settings not saved", "AI 设置保存失败"), body: this.aiError, level: "error" });
      } finally {
        this.aiSaving = false;
        cx.notify();
      }
    });
  },

  selectAiModel(model, cx) {
    const nextModel = String(model ?? "").trim();
    const prevModel = String(this.aiStatus?.model ?? "").trim();
    if (nextModel === prevModel || this.aiSaving) return;
    this.aiSaving = true;
    this.aiError = null;
    this.aiPromptProbeResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      let shouldProbe = false;
      try {
        const next = await this.aiCallWithJsonFile(["ai", "settings-set"], {
          model: nextModel,
          promptMode: "auto",
        });
        if (next) {
          this.aiStatus = next;
          this.droveData = null;
          shouldProbe = Boolean(next.configured);
        }
      } catch (e) {
        this.aiError = String(e?.message ?? e);
        notify({ title: this.tr("AI settings not saved", "AI 设置保存失败"), body: this.aiError, level: "error" });
      } finally {
        this.aiSaving = false;
        cx.notify();
      }
      if (shouldProbe) {
        await this.runPromptModeRedetect(cx, true);
      }
    });
  },

  redetectPromptMode(cx) {
    if (this.aiProbingPromptMode || this.aiSaving) return;
    cx.spawn(async (cx) => {
      await this.runPromptModeRedetect(cx, false);
    });
  },

  async runPromptModeRedetect(cx, autoTriggered = false) {
    if (this.aiProbingPromptMode) return;
    this.aiProbingPromptMode = true;
    this.aiError = null;
    this.aiPromptProbeResult = null;
    cx.notify();
    try {
      const res = await this.aiHcJson(["ai", "probe-prompt-mode"]);
      if (res) {
        if (res.status) {
          this.aiStatus = res.status;
          this.droveData = null;
        }
        this.aiPromptProbeResult = { ...res, autoTriggered };
      }
    } catch (e) {
      this.aiPromptProbeResult = {
        ok: false,
        detectedMode: "pending",
        reason: String(e?.message ?? e),
        autoTriggered,
      };
    } finally {
      this.aiProbingPromptMode = false;
      cx.notify();
    }
  },

  fetchAiModels(cx) {
    if (this.aiModelsLoading) return;
    const baseUrl = (this.droveUrlInput?.value?.() ?? "").trim();
    const savedUrl = String(this.aiStatus?.baseUrl ?? "").trim();
    if (!baseUrl && !savedUrl) {
      this.aiModelsResult = {
        ok: false,
        models: [],
        error: this.tr("Enter a Service URL first", "请先填写远端服务地址"),
      };
      cx.notify();
      return;
    }
    this.aiModelsLoading = true;
    this.aiModelsResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const apiKey = (this.droveKeyInput?.value?.() ?? "").trim();
        const payload = {};
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        const res = await this.aiCallWithJsonFile(["ai", "models"], payload);
        if (!res) return;
        const models = [];
        const seen = new Set();
        for (const m of Array.isArray(res.models) ? res.models : []) {
          const id = String(m ?? "").trim();
          if (id && !seen.has(id)) {
            seen.add(id);
            models.push(id);
          }
        }
        this.aiModelsResult = { ...res, models };
        if (res.ok && this.aiStatus) {
          const patchStatus = { ...this.aiStatus };
          if (models.length > 0) {
            patchStatus.availableModels = models;
          }
          if (res.protocol) {
            patchStatus.protocol = res.protocol;
          }
          this.aiStatus = patchStatus;
        }
      } catch (e) {
        this.aiModelsResult = { ok: false, models: [], error: String(e?.message ?? e) };
      } finally {
        this.aiModelsLoading = false;
        cx.notify();
      }
    });
  },

  testCoreAi(cx) {
    if (this.aiTesting) return;
    this.aiTesting = true;
    this.aiTestResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const baseUrl = this.droveUrlInput.value().trim();
        const apiKey = this.droveKeyInput.value().trim();
        const payload = {};
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        const res = await this.aiCallWithJsonFile(["ai", "test"], payload);
        this.aiTestResult = res;
        this.droveTestResult = res;
        if (res?.ok && this.aiStatus) {
          const patchStatus = { ...this.aiStatus };
          if (Array.isArray(res.availableModels) && res.availableModels.length > 0) {
            patchStatus.availableModels = res.availableModels;
          }
          if (res.protocol) {
            patchStatus.protocol = res.protocol;
          }
          this.aiStatus = patchStatus;
        }
      } catch (e) {
        this.aiTestResult = { ok: false, error: String(e?.message ?? e) };
      } finally {
        this.aiTesting = false;
        cx.notify();
      }
    });
  },

  syncAdapterInputs(status) {
    if (!this.adapterRegistryUrlInput) return;
    this.adapterRegistryUrlInput.set_value(status?.custom_registry_url ?? "");
  },

  async loadDrove() {
    if (this.droveLoading || (typeof checking === "function" && checking())) return;
    this.droveLoading = true;
    this.droveError = null;
    this.adapterError = null;
    try {
      const data = await this.droveHcJson(["drove", "settings"], { timeout: 60000 });
      this.droveData = data;
      this.syncDroveInputs(data);
      try {
        this.adapterStatus = await this.droveHcJson(["adapter", "status"], { timeout: 15000 });
        this.syncAdapterInputs(this.adapterStatus);
      } catch {}
    } catch (e) {
      this.droveError = String(e?.message ?? e);
    } finally {
      this.droveLoading = false;
    }
  },

  mergeDrovePatch(base, incoming) {
    if (!base) return { ...incoming };
    const merged = { ...base, ...incoming };
    if (base.ai && incoming.ai) merged.ai = { ...base.ai, ...incoming.ai };
    if (base.magpie && incoming.magpie) merged.magpie = { ...base.magpie, ...incoming.magpie };
    return merged;
  },

  applyOptimisticDrovePatch(patch) {
    if (!this.droveData || typeof this.droveData !== "object") return;
    const prevCfg = this.droveData.config && typeof this.droveData.config === "object"
      ? this.droveData.config
      : {};
    const nextCfg = { ...prevCfg };
    if ("roles" in patch && patch.roles) nextCfg.roles = JSON.parse(JSON.stringify(patch.roles));
    if ("note" in patch) nextCfg.note = patch.note;
    if (patch.ai && typeof patch.ai === "object") nextCfg.ai = { ...(prevCfg.ai ?? {}), ...patch.ai };
    if (patch.magpie && typeof patch.magpie === "object") nextCfg.magpie = { ...(prevCfg.magpie ?? {}), ...patch.magpie };
    this.droveData = { ...this.droveData, config: nextCfg };
  },

  saveDrovePatch(patch, cx, syncInputs = false) {
    if (!patch || typeof patch !== "object") return;
    const targetMachine = this.droveMachine ?? null;
    const backupData = !this.droveSaving && this.droveData
      ? JSON.parse(JSON.stringify(this.droveData))
      : null;
    this.applyOptimisticDrovePatch(patch);
    if (syncInputs && this.droveData) this.syncDroveInputs(this.droveData);
    this.drovePendingPatch = this.mergeDrovePatch(this.drovePendingPatch, patch);
    if (syncInputs) this.drovePendingSyncInputs = true;
    if (this.droveSaving) {
      cx?.notify?.();
      return;
    }
    this.droveSaving = true;
    this.droveError = null;
    cx?.notify?.();
    cx.spawn(async (cx) => {
      try {
        while (this.drovePendingPatch && (this.droveMachine ?? null) === targetMachine) {
          const nextPatch = this.drovePendingPatch;
          const shouldSync = Boolean(this.drovePendingSyncInputs);
          this.drovePendingPatch = null;
          this.drovePendingSyncInputs = false;
          const next = await this.droveCallWithJsonFile(["drove", "settings-set"], nextPatch);
          if (next && !this.drovePendingPatch && (this.droveMachine ?? null) === targetMachine) {
            this.droveData = next;
            if (shouldSync) this.syncDroveInputs(next);
          }
        }
      } catch (e) {
        if ((this.droveMachine ?? null) === targetMachine) {
          this.drovePendingPatch = null;
          this.drovePendingSyncInputs = false;
          if (backupData) this.droveData = backupData;
          this.droveError = String(e?.message ?? e);
          notify({ title: this.tr("Drove settings not saved", "Drove 设置保存失败"), body: this.droveError, level: "error" });
        }
      } finally {
        this.droveSaving = false;
        cx?.notify?.();
      }
    });
  },

  async runDroveProbe(cx) {
    if (this.droveProbePromise) return this.droveProbePromise;
    const targetMachine = this.droveMachine;
    const key = targetMachine ?? "__local__";
    this.droveProbing = true;
    this.droveError = null;
    cx?.notify?.();
    const task = (async () => {
      try {
        const snap = await this.droveHcJson(["drove", "probe", "--refresh"], { timeout: 180000 });
        if (this.droveMachine !== targetMachine) return false;
        if (snap && this.droveData) this.droveData = { ...this.droveData, agents: snap };
        else {
          await this.loadDrove();
          if (snap && this.droveData) this.droveData = { ...this.droveData, agents: snap };
        }
        try {
          this.adapterStatus = await this.droveHcJson(["adapter", "status", "--refresh"], { timeout: 30000 });
          this.syncAdapterInputs(this.adapterStatus);
        } catch {}
        this.droveAutoProbed = { ...(this.droveAutoProbed ?? {}), [key]: true };
        return true;
      } catch (e) {
        if (this.droveMachine === targetMachine) {
          this.droveError = String(e?.message ?? e);
        }
        return false;
      } finally {
        this.droveProbing = false;
        if (this.droveProbePromise === task) this.droveProbePromise = null;
        cx?.notify?.();
      }
    })();
    this.droveProbePromise = task;
    return task;
  },

  probeDroveAgents(cx) {
    if (this.droveProbing || this.droveProbePromise) return;
    cx.spawn(async (cx) => {
      await this.runDroveProbe(cx);
    });
  },

  refreshAgentsDetection(cx) {
    this.loadDroveFixKnownAgents(cx, true);
    this.probeDroveAgents(cx);
  },

  selectTargetMachine(value, cx) {
    this.droveMachine = value;
    this.droveData = null;
    this.drovePendingPatch = null;
    this.drovePendingSyncInputs = false;
    this.droveProbePromise = null;
    this.adapterStatus = null;
    this.adapterError = null;
    this.adapterActionFeedback = {};
    this.picking = null;
    this.droveModelSubmit = null;
    this.droveStrengthSubmit = null;
    this.droveTestResult = null;
    this.droveAiConfigResult = null;
    this.droveRolesBackup = null;
    this.droveAiConfigMode = null;
    this.droveMagpieResult = null;
    this.droveProbeFixOpen = false;
    this.droveProbeFixFocusId = null;
    this.droveProbeFixAgent = null;
    this.droveProbeFixModel = null;
    this.droveProbeFixEffort = null;
    this.agentAiInstallTargetId = null;
    this.agentAiInstallAgent = null;
    this.agentAiInstallModel = null;
    this.agentAiInstallEffort = null;
    this.syncAdapterInputs(null);
    cx.spawn(async (cx) => {
      await this.loadDrove();
      if (this.section === "agents") {
        this.loadDroveFixKnownAgents(cx);
      }
      this.maybeAutoProbeDrove(cx);
      cx.notify();
    });
  },

  openAgentsSection(cx) {
    if (this.recordingTarget) this.cancelRecordingShortcut(null);
    this.section = "agents";
    this.picking = null;
    this.machineEdit = null;
    this.handle?.focus?.();
    cx.spawn(async (cx) => {
      if (this.machineList === null) await this.loadMachines();
      if (!this.droveData || !this.adapterStatus) await this.loadDrove();
      this.loadDroveFixKnownAgents(cx);
      this.maybeAutoProbeDrove(cx);
      cx.notify();
    });
    cx.notify();
  },

  saveAcpConfig(patch, cx) {
    if (this.adapterConfigSaving || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine;
    const args = ["adapter", "config"];
    if ("autoInstall" in patch) {
      args.push("--auto-install", patch.autoInstall ? "true" : "false");
    }
    if ("registryUrl" in patch) {
      const trimmed = String(patch.registryUrl ?? "").trim();
      if (trimmed) args.push("--registry-url", trimmed);
      else args.push("--clear-registry-url");
    }
    if ("defaultPermissions" in patch && patch.defaultPermissions) {
      args.push("--default-permissions", String(patch.defaultPermissions));
    }
    if ("injectMcp" in patch) {
      args.push("--inject-mcp", patch.injectMcp ? "true" : "false");
    }
    if (args.length <= 2) return;
    this.adapterConfigSaving = true;
    this.adapterError = null;
    cx?.notify?.();
    cx.spawn(async (cx) => {
      try {
        const res = await this.droveHcJson(args, { timeout: 20000 });
        if (this.droveMachine !== targetMachine) return;
        if (res) {
          this.adapterStatus = res;
          this.syncAdapterInputs(res);
        }
      } catch (e) {
        if (this.droveMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          notify({
            title: this.tr("ACP configuration not saved", "ACP 配置保存失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterConfigSaving = false;
        cx?.notify?.();
      }
    });
  },

  checkAdapterUpdates(cx) {
    if (this.adapterBusy || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine;
    this.adapterBusy = "check";
    this.adapterError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const res = await this.droveHcJson(["adapter", "status", "--refresh"], { timeout: 30000 });
        if (this.droveMachine !== targetMachine) return;
        if (res) {
          this.adapterStatus = res;
          this.syncAdapterInputs(res);
        }
        if (res?.registry_error) {
          this.adapterError = String(res.registry_error);
          notify({
            title: this.tr("Failed to check ACP updates", "检查 ACP 更新失败"),
            body: this.adapterError,
            level: "error",
          });
          return;
        }
        const adapters = Array.isArray(res?.adapters) ? res.adapters : [];
        const managed = adapters.filter((a) => a?.source === "managed" && a?.installed);
        const updatable = managed.filter((a) => Boolean(a.update_available));
        const now = Date.now();
        const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
        if (updatable.length > 0) {
          for (const item of updatable) {
            delete nextFeedback[item.preset_id];
          }
          this.adapterActionFeedback = nextFeedback;
          const summary = updatable
            .map((u) => `${u.preset_id}${u.version ? ` v${u.version}` : ""} → v${u.latest_version}`)
            .join(", ");
          notify({
            title: this.tr(
              `${updatable.length} ACP adapter update${updatable.length > 1 ? "s" : ""} available`,
              `发现 ${updatable.length} 个 ACP 适配器可更新`,
            ),
            body: summary,
            level: "info",
          });
        } else {
          for (const item of managed) {
            nextFeedback[item.preset_id] = {
              action: "up_to_date",
              version: item.version ?? null,
              error: null,
              at: now,
            };
          }
          this.adapterActionFeedback = nextFeedback;
          notify({
            title: this.tr("ACP adapters are up to date", "ACP 适配器已是最新版本"),
            body: managed.length > 0
              ? managed.map((m) => `${m.preset_id}${m.version ? ` v${m.version}` : ""}`).join(", ")
              : this.tr("No managed ACP adapters installed yet.", "当前尚未安装托管 ACP 适配器。"),
            level: "info",
          });
        }
      } catch (e) {
        if (this.droveMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          notify({
            title: this.tr("Failed to check ACP updates", "检查 ACP 更新失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterBusy = false;
        cx.notify();
      }
    });
  },

  runAdapterAction(cx, mode, presetId = null) {
    if (this.adapterBusy || (typeof checking === "function" && checking())) return;
    const targetMachine = this.droveMachine;
    const isUpdate = mode === "update";
    this.adapterBusy = presetId ? `${mode}:${presetId}` : mode;
    this.droveError = null;
    this.adapterError = null;
    if (presetId) {
      const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
      delete nextFeedback[presetId];
      this.adapterActionFeedback = nextFeedback;
    } else {
      this.adapterActionFeedback = {};
    }
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        let args;
        if (isUpdate) {
          args = presetId ? ["adapter", "update", presetId] : ["adapter", "update"];
        } else if (mode === "reinstall") {
          args = presetId ? ["adapter", "install", presetId, "--force"] : ["adapter", "install", "--detected", "--force"];
        } else if (mode === "install-all") {
          args = ["adapter", "install", "--all"];
        } else {
          args = presetId ? ["adapter", "install", presetId] : ["adapter", "install", "--detected"];
        }
        const res = await this.droveHcJson(args, { timeout: 600000 });
        if (this.droveMachine !== targetMachine) return;
        const results = Array.isArray(res?.results) ? res.results : [];
        const now = Date.now();
        const nextFeedback = { ...(this.adapterActionFeedback ?? {}) };
        for (const item of results) {
          if (!item?.preset_id) continue;
          nextFeedback[item.preset_id] = {
            action: item.action,
            version: item.version ?? null,
            error: item.error ?? null,
            at: now,
          };
        }
        this.adapterActionFeedback = nextFeedback;

        const failed = results.filter((r) => r.action === "failed");
        const changed = results.filter((r) => r.action === "installed" || r.action === "updated");
        const upToDate = results.filter((r) => r.action === "up_to_date" || r.action === "already_ready");
        if (failed.length > 0) {
          const partial = changed.length > 0 || upToDate.length > 0;
          notify({
            title: isUpdate
              ? partial
                ? this.tr("ACP adapter update partially failed", "ACP 适配器部分更新失败")
                : this.tr("ACP adapter update failed", "ACP 适配器更新失败")
              : partial
                ? this.tr("ACP adapter install partially failed", "ACP 适配器部分安装失败")
                : this.tr("ACP adapter install failed", "ACP 适配器安装失败"),
            body: failed.map((f) => `${f.preset_id}: ${f.error || "failed"}`).join("; "),
            level: partial ? "warning" : "error",
          });
        } else if (changed.length > 0) {
          const changedSummary = changed.map((c) => `${c.preset_id}${c.version ? ` v${c.version}` : ""}`).join(", ");
          const extraUpToDate =
            upToDate.length > 0
              ? this.tr(
                  ` (${upToDate.map((u) => u.preset_id).join(", ")} already up to date)`,
                  `（${upToDate.map((u) => u.preset_id).join("、")} 已是最新）`,
                )
              : "";
          notify({
            title: isUpdate
              ? this.tr("ACP adapters updated", "ACP 适配器已更新")
              : this.tr("ACP adapters ready", "ACP 适配器已就绪"),
            body: `${changedSummary}${extraUpToDate}`,
            level: "success",
          });
        } else if (upToDate.length > 0) {
          notify({
            title: this.tr("ACP adapters already up to date", "ACP 适配器已是最新版本"),
            body: upToDate.map((u) => `${u.preset_id}${u.version ? ` v${u.version}` : ""}`).join(", "),
            level: "info",
          });
        } else {
          notify({
            title: isUpdate
              ? this.tr("No managed ACP adapters to update", "没有需要更新的托管 ACP 适配器")
              : this.tr("No ACP adapters needed installation", "没有需要安装的 ACP 适配器"),
            level: "info",
          });
        }
        try {
          this.adapterStatus = await this.droveHcJson(["adapter", "status"], { timeout: 15000 });
          this.syncAdapterInputs(this.adapterStatus);
        } catch {}
        if (changed.length > 0) {
          await this.runDroveProbe(cx);
        }
      } catch (e) {
        if (this.droveMachine === targetMachine) {
          this.adapterError = String(e?.message ?? e);
          if (presetId) {
            this.adapterActionFeedback = {
              ...(this.adapterActionFeedback ?? {}),
              [presetId]: {
                action: "failed",
                version: null,
                error: this.adapterError,
                at: Date.now(),
              },
            };
          }
          notify({
            title: isUpdate
              ? this.tr("ACP adapter update failed", "ACP 适配器更新失败")
              : this.tr("ACP adapter install failed", "ACP 适配器安装失败"),
            body: this.adapterError,
            level: "error",
          });
        }
      } finally {
        this.adapterBusy = false;
        cx.notify();
      }
    });
  },

  buildDroveProbeFixPrompt(errorAgents) {
    const machineLabel = this.droveMachine || this.tr("this computer (local)", "本机（local）");
    const errLines = errorAgents.map((a) => {
      const cmd = Array.isArray(a.command) && a.command.length > 0 ? a.command.join(" ") : a.id;
      const err = String(a.error ?? "").trim();
      const kind = a.issueKind === "adapter"
        ? "managed_acp_adapter_install"
        : a.issueKind === "env"
          ? "environment_detection"
          : a.issueKind === "auth"
            ? "acp_auth_required"
            : "acp_probe";
      return `- agent: ${a.id}\n  kind: ${kind}\n  command: ${cmd}\n  path: ${a.path ?? "(unknown)"}\n  error: ${this.stripAcpAuthRawNoise(err)}`;
    });

    if (this.lang() === "zh-CN") {
      return [
        `请帮我排查 Herdr2 在目标主机「${machineLabel}」上检测到的智能体与 ACP 异常：`,
        "",
        ...errLines,
        "",
        "【重要约束】不要直接开始修复！在我明确确认修复方案前，禁止执行任何修改配置/文件、安装/升级软件、登录或重启服务等变更操作，仅允许进行只读排查。",
        "",
        "请严格按以下阶段推进：",
        "1. **只读排查与解读错误原因**：",
        "   - 对比守护进程 `herdr2 serve` 与当前交互式 Shell 的环境差异（尤其是 HTTP_PROXY/HTTPS_PROXY/ALL_PROXY、PATH、Node/npm、认证凭据文件如 `~/.pi/agent/auth.json` / `models.json`、Windows 注册表用户环境变量 vs PowerShell `$PROFILE` / `~/.bashrc`、以及 ACP 适配器是否已安装）。",
        "   - 区分哪些是“工作区 CLI 正常但守护进程无头 ACP 探测环境缺失”导致的假阳性，哪些是需要登录、修配置、设代理镜像或安装适配器的真实问题。",
        "   - 逐项向我清楚解读每个异常 Agent 的报错含义与根本原因。",
        "2. **制定修复方案并等待确认**：",
        "   - 针对每个问题给出具体、可执行的修复方案（说明拟执行的命令、会改动的配置或文件、是否需要我手动交互登录如 `claude` / `cursor-agent login` / `grok login` 或重启服务，以及潜在影响）。",
        "   - 输出错误原因解读与修复方案后立即停下，等待我明确确认（或指定只修复其中部分问题），切勿直接开始修复。",
        "3. **用户确认后再开始修复与验证**：",
        "   - 收到我的确认后，再按确认的方案逐步执行修复；需要我手动交互的步骤给出清晰指引。",
        "   - 修复完成后执行 `h2 adapter status` 与 `h2 drove probe --refresh` 验证异常是否已消除。",
      ].join("\n");
    }
    return [
      `Please help investigate the Herdr2 Agents & ACP errors on "${machineLabel}":`,
      "",
      ...errLines,
      "",
      "[IMPORTANT] Do NOT start fixing directly! Until I explicitly confirm the fix plan, only perform read-only diagnostics—do not modify files or configs, install/upgrade packages, run logins, or restart services.",
      "",
      "Please follow these phases strictly:",
      "1. **Read-only diagnosis & explain root causes**:",
      "   - Compare the `herdr2 serve` daemon environment against the interactive shell (HTTP_PROXY/HTTPS_PROXY/ALL_PROXY, PATH, Node/npm, persistent auth files like `~/.pi/agent/auth.json` / `models.json`, Windows Registry user env vars vs PowerShell `$PROFILE` / `~/.bashrc`, and installed ACP adapters).",
      "   - Distinguish workspace-CLI vs headless-ACP false positives from genuine missing-adapter, network/mirror, config, or login issues.",
      "   - Clearly explain what each error means and its root cause.",
      "2. **Propose a fix plan & wait for confirmation**:",
      "   - Draft a concrete, actionable fix plan for each issue (commands to run, files/configs to change, any manual interactive login steps such as `claude` / `cursor-agent login` / `grok login` or daemon restarts, and potential impact).",
      "   - Stop after presenting the root-cause explanation and fix plan, and wait for my explicit confirmation before making any changes.",
      "3. **Start fixing only after confirmation & verify**:",
      "   - Once I confirm (all or selected items), execute the approved plan step by step and guide me through any interactive steps.",
      "   - After fixing, run `h2 adapter status` and `h2 drove probe --refresh` to verify the errors are resolved.",
    ].join("\n");
  },
};
