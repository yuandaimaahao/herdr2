import { hc, appHome, writeTextFile, notify, checking } from "herdr";

export const aiActionsMethods = {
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

  syncAiInputs(status) {
    this.aiUrlInput.set_value(status?.baseUrl ?? "");
    this.aiKeyInput.set_value("");
    this.aiKeyDirty = false;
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
    const baseUrl = (this.aiUrlInput?.value?.() ?? "").trim();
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
        const apiKey = (this.aiKeyInput?.value?.() ?? "").trim();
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
        const baseUrl = this.aiUrlInput.value().trim();
        const apiKey = this.aiKeyInput.value().trim();
        const payload = {};
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        const res = await this.aiCallWithJsonFile(["ai", "test"], payload);
        this.aiTestResult = res;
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

  aiAvailableModels() {
    const seen = new Set();
    const out = [];
    const add = (m) => {
      const id = String(m ?? "").trim();
      if (id && !seen.has(id)) {
        seen.add(id);
        out.push(id);
      }
    };
    for (const m of this.aiModelsResult?.models ?? []) add(m);
    for (const m of this.aiTestResult?.availableModels ?? []) add(m);
    if (this.aiTestResult?.discoveredModel) add(this.aiTestResult.discoveredModel);
    for (const m of this.aiStatus?.availableModels ?? []) add(m);
    return out;
  },

  effortLabel(eff) {
    switch (eff) {
      case "low": return this.tr("Low", "低");
      case "medium": return this.tr("Med", "中");
      case "high": return this.tr("High", "高");
      case "xhigh": return this.tr("Max", "极高");
      default: return eff;
    }
  },

  aiEffortLabel(eff) {
    switch (eff) {
      case "auto": return this.tr("Auto", "默认");
      case "none": return this.tr("Off", "关闭");
      case "low": return this.tr("Low", "低");
      case "medium": return this.tr("Med", "中");
      case "high": return this.tr("High", "高");
      default: return eff;
    }
  },

  aiProtocolLabel(proto) {
    const clean = String(proto ?? "").trim().toLowerCase();
    if (clean === "anthropic" || clean === "claude") return "Claude";
    if (clean === "openai") return "OpenAI";
    return null;
  },

  aiPromptModeLabel(mode) {
    switch (mode) {
      case "shared_prefix": return this.tr("Shared Prefix", "长共享前缀");
      case "compact": return this.tr("Compact", "精简提示词");
      case "auto":
      default: return this.tr("Auto", "自动");
    }
  },

  normalizeAiContextInput(raw) {
    const clean = String(raw ?? "").trim().toLowerCase();
    if (!clean || clean === "auto" || clean === "default") return "";
    return clean;
  },

  parseAiMaxTokensInput(raw) {
    if (typeof raw === "number") {
      if (!Number.isFinite(raw)) return null;
      const n = Math.round(raw);
      return n <= 0 ? 0 : Math.max(64, Math.min(131072, n));
    }
    const clean = String(raw ?? "").trim().toLowerCase();
    if (!clean || clean === "auto" || clean === "default" || clean === "0") return 0;
    let n;
    if (clean.endsWith("k")) {
      const num = Number(clean.slice(0, -1).trim());
      if (!Number.isFinite(num) || num <= 0) return null;
      n = Math.round(num * 1024);
    } else {
      const num = Number(clean);
      if (!Number.isFinite(num) || num <= 0) return null;
      n = Math.round(num);
    }
    return Math.max(64, Math.min(131072, n));
  },
};