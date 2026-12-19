import { svg, image } from "gpui-kit";
import { run, notify, checking } from "herdr";
import { DROVE_FALLBACK_AGENTS, DROVE_AGENT_ICONS } from "../catalog.js";

export const droveModelsMethods = {
  testDroveAi(cx) {
    if (this.droveAiTesting) return;
    this.droveAiTesting = true;
    this.droveTestResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const baseUrl = this.droveUrlInput.value().trim();
        const apiKey = this.droveKeyInput.value().trim();
        const payload = {};
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        this.droveTestResult = await this.droveCallWithJsonFile(["drove", "ai-test"], payload);
      } catch (e) {
        this.droveTestResult = { ok: false, error: String(e?.message ?? e) };
      } finally {
        this.droveAiTesting = false;
        cx.notify();
      }
    });
  },

  hasCachedAgentModels() {
    const snap = this.droveData?.agents;
    if (!snap?.fullProbe) return false;
    const agents = snap.agents ?? [];
    if (agents.length === 0) return false;
    return agents.some((a) => a.installed && (a.models?.length ?? 0) > 0);
  },

  aiConfigureDroveRoles(mode, cx) {
    if (this.droveAiConfiguring) return;
    const effMode = mode === "strengths" ? "strengths" : mode === "notes" ? "notes" : mode === "all" ? "all" : "models";
    this.droveAiConfiguring = true;
    this.droveAiRunningMode = effMode;
    this.droveAiStage = null;
    this.droveAiConfigResult = null;
    this.droveError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        if (!this.droveData) {
          await this.loadDrove();
          cx.notify();
        }
        const prevRoles = this.droveData?.config?.roles
          ? JSON.parse(JSON.stringify(this.droveData.config.roles))
          : null;
        const prevNote = String(this.droveData?.config?.note ?? "");
        let refreshedBeforeAi = false;
        if (this.droveProbePromise) {
          this.droveAiStage = "probing";
          cx.notify();
          if (await this.droveProbePromise) refreshedBeforeAi = true;
        }
        if (!this.hasCachedAgentModels()) {
          this.droveAiStage = "probing";
          cx.notify();
          if (await this.runDroveProbe(cx)) refreshedBeforeAi = true;
        }
        this.droveAiStage = "generating";
        cx.notify();
        const instruction = (this.droveAiRolePromptInput?.value?.() ?? "").trim();
        const baseUrl = (this.droveUrlInput?.value?.() ?? "").trim();
        const apiKey = (this.droveKeyInput?.value?.() ?? "").trim();
        const model = (this.aiStatus?.model ?? this.droveData?.config?.ai?.model ?? "").trim();
        const payload = { mode: effMode, apply: true, language: this.lang() };
        if (instruction) payload.instruction = instruction;
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        if (model) payload.model = model;
        const res = await this.droveCallWithJsonFile(["drove", "roles-ai-config"], payload, { timeout: 180000 });
        this.droveAiConfigResult = res
          ? { ...res, mode: effMode, probedRefreshed: Boolean(res.probedRefreshed || refreshedBeforeAi) }
          : res;
        if (res?.ok) {
          if (prevRoles) {
            this.droveRolesBackup = { roles: prevRoles, note: prevNote, mode: effMode, at: Date.now() };
          }
          if (res.settings) {
            this.droveData = res.settings;
          } else {
            await this.loadDrove();
          }
        }
      } catch (e) {
        this.droveAiConfigResult = { ok: false, mode: effMode, error: String(e?.message ?? e) };
      } finally {
        this.droveAiConfiguring = false;
        this.droveAiRunningMode = null;
        this.droveAiStage = null;
        cx.notify();
      }
    });
  },

  aiGenerateDroveNote(scope, roleId, candIdx, cx) {
    if (this.droveNoteAiTarget || this.droveStrengthAiTarget || this.droveAiConfiguring) return;
    const targetKey = `candidate:${roleId}:${candIdx}`;
    this.droveNoteAiTarget = targetKey;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        if (!this.droveData) {
          await this.loadDrove();
          cx.notify();
        }
        const draft = (this.droveCandNoteInput?.value?.() ?? "").trim();
        const baseUrl = (this.droveUrlInput?.value?.() ?? "").trim();
        const apiKey = (this.droveKeyInput?.value?.() ?? "").trim();
        const model = (this.aiStatus?.model ?? this.droveData?.config?.ai?.model ?? "").trim();
        const payload = {
          mode: "notes",
          noteScope: "candidate",
          targetRole: roleId,
          targetCandidateIndex: candIdx,
          apply: false,
          language: this.lang(),
        };
        if (draft) payload.instruction = draft;
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        if (model) payload.model = model;
        const res = await this.droveCallWithJsonFile(["drove", "roles-ai-config"], payload, { timeout: 180000 });
        if (res?.ok && res?.note) {
          const generated = String(res.note).trim();
          if (this.picking === `drove-note:${roleId}-c${candIdx}`) {
            this.droveCandNoteInput.set_value(generated);
            this.droveCandNoteInput.focus();
          }
        } else {
          notify({
            title: this.tr("AI note generation failed", "AI 生成备注失败"),
            body: String(res?.error ?? this.tr("No note returned by AI", "AI 未返回有效备注")),
            level: "error",
          });
        }
      } catch (e) {
        notify({
          title: this.tr("AI note generation failed", "AI 生成备注失败"),
          body: String(e?.message ?? e),
          level: "error",
        });
      } finally {
        if (this.droveNoteAiTarget === targetKey) {
          this.droveNoteAiTarget = null;
        }
        cx.notify();
      }
    });
  },

  aiConfigureCandidateStrengths(roleId, candIdx, cx) {
    if (this.droveStrengthAiTarget || this.droveNoteAiTarget || this.droveAiConfiguring) return;
    const targetKey = `candidate:${roleId}:${candIdx}`;
    this.droveStrengthAiTarget = targetKey;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        if (!this.droveData) {
          await this.loadDrove();
          cx.notify();
        }
        const prevRoles = this.droveData?.config?.roles
          ? JSON.parse(JSON.stringify(this.droveData.config.roles))
          : null;
        const prevNote = String(this.droveData?.config?.note ?? "");
        const hint = (this.droveStrengthInput?.value?.() ?? "").trim();
        const baseUrl = (this.droveUrlInput?.value?.() ?? "").trim();
        const apiKey = (this.droveKeyInput?.value?.() ?? "").trim();
        const model = (this.aiStatus?.model ?? this.droveData?.config?.ai?.model ?? "").trim();
        const payload = {
          mode: "strengths",
          targetRole: roleId,
          targetCandidateIndex: candIdx,
          apply: true,
          language: this.lang(),
        };
        if (hint) payload.instruction = hint;
        if (baseUrl) payload.baseUrl = baseUrl;
        if (apiKey) payload.apiKey = apiKey;
        if (model) payload.model = model;
        const res = await this.droveCallWithJsonFile(["drove", "roles-ai-config"], payload, { timeout: 180000 });
        if (res?.ok && Array.isArray(res?.strengths) && res.strengths.length > 0) {
          if (prevRoles) {
            this.droveRolesBackup = { roles: prevRoles, note: prevNote, mode: "strengths", at: Date.now() };
          }
          if (res.settings) {
            this.droveData = res.settings;
          } else {
            await this.loadDrove();
          }
          if (hint && this.picking === `drove-str:${roleId}-c${candIdx}`) {
            this.droveStrengthFilter = "";
            this.droveStrengthInput.set_value("");
          }
        } else {
          notify({
            title: this.tr("AI strengths configuration failed", "AI 配置擅长任务失败"),
            body: String(res?.error ?? this.tr("No strengths returned by AI", "AI 未返回有效的擅长任务")),
            level: "error",
          });
        }
      } catch (e) {
        notify({
          title: this.tr("AI strengths configuration failed", "AI 配置擅长任务失败"),
          body: String(e?.message ?? e),
          level: "error",
        });
      } finally {
        if (this.droveStrengthAiTarget === targetKey) {
          this.droveStrengthAiTarget = null;
        }
        cx.notify();
      }
    });
  },

  restoreDroveRolesBackup(cx) {
    if (!this.droveRolesBackup?.roles || this.droveSaving || this.droveAiConfiguring) return;
    const prev = this.droveRolesBackup;
    this.droveRolesBackup = null;
    this.droveAiConfigResult = { ok: true, restored: true };
    const patch = { roles: prev.roles };
    if (typeof prev.note === "string") {
      patch.note = prev.note;
    }
    this.saveDrovePatch(patch, cx, true);
  },

  testDroveMagpie(cx) {
    if (this.droveMagpieTesting) return;
    this.droveMagpieTesting = true;
    this.droveMagpieResult = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const url = this.droveMagpieUrlInput.value().trim();
        const args = ["drove", "magpie-test"];
        if (url) args.push("--url", url);
        this.droveMagpieResult = await this.droveHcJson(args);
      } catch (e) {
        this.droveMagpieResult = { ok: false, error: String(e?.message ?? e) };
      } finally {
        this.droveMagpieTesting = false;
        cx.notify();
      }
    });
  },

  maybeAutoProbeDrove(cx) {
    const key = this.droveMachine ?? "__local__";
    if (this.droveAutoProbed?.[key] || this.droveProbing || (typeof checking === "function" && checking())) return;
    if (!this.droveData?.agents?.agents) return;
    this.droveAutoProbed = { ...(this.droveAutoProbed ?? {}), [key]: true };
    if (this.droveData.agents.fullProbe) return;
    this.probeDroveAgents(cx);
  },

  probedAgents() {
    const probed = this.droveData?.agents?.agents ?? [];
    if (probed.length > 0) return probed;
    return DROVE_FALLBACK_AGENTS.map((id) => ({ id, name: id, installed: false, models: [], efforts: [] }));
  },

  agentProbeError(agent) {
    const raw = String(agent?.error ?? "").trim();
    return raw || null;
  },

  isAcpAuthError(raw) {
    const lower = String(raw ?? "").trim().toLowerCase();
    if (!lower) return false;
    return (
      lower.includes("authentication required") ||
      lower.includes("auth_required") ||
      lower.includes("configure an api key") ||
      lower.includes("cursor_login") ||
      lower.includes("cursor-agent login") ||
      lower.includes("grok login") ||
      lower.includes("agent login") ||
      lower.includes("onboarding is incomplete") ||
      lower.includes("please run /login") ||
      lower.includes("not logged in") ||
      lower.includes("login required") ||
      lower.includes("please log in") ||
      lower.includes("please login") ||
      lower.includes("sign in required") ||
      lower.includes("session expired") ||
      lower.includes("unauthenticated") ||
      lower.includes("unauthorized") ||
      (lower.includes("-32000") && (lower.includes("auth") || lower.includes("login") || lower.includes("api key")))
    );
  },

  stripAcpAuthRawNoise(raw) {
    let text = String(raw ?? "").trim();
    if (!text) return "";
    if (!this.isAcpAuthError(text)) return text;
    const stderrSplit = text.split(/\r?\nstderr:\r?\n/i);
    if (stderrSplit.length > 1 && /^\s*Error handling request\b/i.test(stderrSplit[1])) {
      text = stderrSplit[0].trim();
    }
    const authMethodsIdx = text.indexOf(': {"authMethods":');
    if (authMethodsIdx >= 0) {
      const prefix = text.slice(0, authMethodsIdx).trim();
      const tail = text.slice(authMethodsIdx);
      const codeMatch = tail.match(/\(code\s+-?\d+\)\s*$/);
      text = codeMatch ? `${prefix} ${codeMatch[0]}` : prefix;
    }
    return text;
  },

  formatAgentProbeError(raw, agentId = null) {
    const cleaned = this.stripAcpAuthRawNoise(raw);
    if (!cleaned) return "";
    if (this.isAcpAuthError(cleaned) && agentId) {
      const spec = this.agentLoginSpec(agentId);
      if (spec) {
        const hint = this.tr(`Login / API key required · ${spec.hintEn}`, `需登录或配置 API Key · ${spec.hintZh}`);
        return hint.length > 160 ? `${hint.slice(0, 159).trimEnd()}…` : hint;
      }
    }
    const lines = cleaned
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean);
    if (lines.length === 0) return "";
    const headline = lines[0];
    const stderrIdx = lines.findIndex((l) => l.toLowerCase() === "stderr:");
    const stderrLine = stderrIdx >= 0 ? lines.slice(stderrIdx + 1).find(Boolean) : null;
    let combined = stderrLine && !headline.includes(stderrLine) ? `${headline} · ${stderrLine}` : headline;
    if (combined.length > 160) combined = `${combined.slice(0, 159).trimEnd()}…`;
    return combined;
  },

  droveProbeSummary() {
    const agents = this.probedAgents();
    const installed = agents.filter((a) => Boolean(a.installed));
    const errored = installed.filter((a) => this.agentProbeError(a) !== null);
    const ready = installed.filter((a) => this.agentProbeError(a) === null);
    const missing = agents.filter((a) => !a.installed);
    return { total: agents.length, installed, ready, errored, missing };
  },

  probedModelsFromList(agentsList, agentId) {
    const canon = this.canonicalFixAgentId(agentId);
    const a = (agentsList ?? []).find((x) => x?.id === agentId || this.canonicalFixAgentId(x?.id) === canon);
    const out = [];
    const seen = new Set();
    for (const raw of a?.models ?? []) {
      const id = (typeof raw === "string" ? raw : raw?.id ?? "").trim();
      if (!id || seen.has(id)) continue;
      seen.add(id);
      const name = typeof raw === "string" ? null : raw?.name;
      out.push({ id, label: name && name !== id ? `${id} · ${name}` : id });
    }
    return out;
  },

  probedModelsFor(agentId) {
    return this.probedModelsFromList(this.probedAgents(), agentId);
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
    for (const m of this.droveTestResult?.availableModels ?? []) add(m);
    if (this.droveTestResult?.discoveredModel) add(this.droveTestResult.discoveredModel);
    for (const m of this.aiStatus?.availableModels ?? []) add(m);
    for (const m of this.droveData?.aiStatus?.availableModels ?? []) add(m);
    return out;
  },

  agentIconMeta(agentId) {
    const key = String(agentId ?? "").trim().toLowerCase();
    return DROVE_AGENT_ICONS[key] ?? { path: "icons/agent.svg", tint: true };
  },

  agentIconEl(t, agentId, size = 14) {
    const meta = this.agentIconMeta(agentId);
    return meta.tint
      ? svg(meta.path).size(size).flex_none().text_color(t.muted)
      : image(meta.path).w(size).h(size).flex_none();
  },

  roleDisplayTitle(roleId, role) {
    switch (roleId) {
      case "coder": return this.tr("Coder", "程序员");
      case "tester": return this.tr("Tester", "测试员");
      case "writer": return this.tr("Tech Writer", "技术作家");
      case "illustrator": return this.tr("Illustrator", "绘图员");
      case "reviewer": return this.tr("Reviewer", "审查员");
      case "researcher": return this.tr("Researcher", "调研员");
      default: return role?.label || roleId;
    }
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
