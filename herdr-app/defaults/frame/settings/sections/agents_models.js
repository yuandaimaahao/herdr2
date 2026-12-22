import { svg, image } from "gpui-kit";
import { FALLBACK_AGENTS, AGENT_ICONS } from "../catalog.js";

export const agentsModelsMethods = {
  hasCachedAgentModels() {
    const snap = this.probeData?.agents;
    if (!snap?.fullProbe) return false;
    const agents = snap.agents ?? [];
    if (agents.length === 0) return false;
    return agents.some((a) => a.installed && (a.models?.length ?? 0) > 0);
  },

  maybeAutoProbe(cx) {
    const key = this.probeMachine ?? "__local__";
    if (this.autoProbed?.[key] || this.probeRunning || (typeof checking === "function" && checking())) return;
    if (!this.probeData?.agents?.agents) return;
    this.autoProbed = { ...(this.autoProbed ?? {}), [key]: true };
    if (this.probeData.agents.fullProbe) return;
    this.probeAgents(cx);
  },

  probedAgents() {
    const probed = this.probeData?.agents?.agents ?? [];
    if (probed.length > 0) return probed;
    return FALLBACK_AGENTS.map((id) => ({ id, name: id, installed: false, models: [], efforts: [] }));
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

  probeSummary() {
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

  agentIconMeta(agentId) {
    const key = String(agentId ?? "").trim().toLowerCase();
    return AGENT_ICONS[key] ?? { path: "icons/agent.svg", tint: true };
  },

  agentIconEl(t, agentId, size = 14) {
    const meta = this.agentIconMeta(agentId);
    return meta.tint
      ? svg(meta.path).size(size).flex_none().text_color(t.muted)
      : image(meta.path).w(size).h(size).flex_none();
  },

  modelHasEmbeddedEffort(modelId) {
    const raw = String(modelId ?? "").trim();
    const lower = raw.toLowerCase();
    if (!lower || lower === "auto" || lower === "default" || lower === "default[]") return false;
    let slug = lower;
    const bracketStart = lower.indexOf("[");
    if (bracketStart >= 0 && lower.endsWith("]")) {
      const inner = lower.slice(bracketStart + 1, -1);
      for (const entry of inner.split(",")) {
        const eq = entry.indexOf("=");
        if (eq < 0) continue;
        const k = entry.slice(0, eq).trim();
        const v = entry.slice(eq + 1).trim();
        if (["effort", "reasoning_effort", "reasoning", "thought", "thought_level", "thinking"].includes(k) && v && v !== "auto" && v !== "default") {
          return true;
        }
      }
      slug = lower.slice(0, bracketStart).trim();
    }
    if (slug.endsWith("-fast")) slug = slug.slice(0, -5);
    if (/\(\s*(none|minimal|low|medium|med|high|xhigh|extra[-_ ]?high|max|thinking)\s*\)$/.test(slug)) {
      return true;
    }
    return ["-none", "-minimal", "-low", "-medium", "-med", "-high", "-xhigh", "-extra-high", "-max", "-thinking"].some((s) =>
      slug.endsWith(s),
    );
  },

  normalizeCursorBaseModel(modelId) {
    let base = String(modelId ?? "").trim();
    if (!base) return "";
    const bracketStart = base.indexOf("[");
    if (bracketStart >= 0 && base.endsWith("]")) {
      base = base.slice(0, bracketStart).trim();
    }
    if (base.toLowerCase().startsWith("cursor-")) base = base.slice(7);
    if (base.toLowerCase().endsWith("-fast")) base = base.slice(0, -5);
    if (base.toLowerCase().endsWith("-thinking")) base = base.slice(0, -9);
    for (const suffix of ["-extra-high", "-xhigh", "-minimal", "-medium", "-none", "-high", "-low", "-med", "-max"]) {
      if (base.toLowerCase().endsWith(suffix)) {
        base = base.slice(0, -suffix.length);
        break;
      }
    }
    if (base.toLowerCase().endsWith("-thinking")) base = base.slice(0, -9);
    return base;
  },

  cursorContextChoicesFor(modelId) {
    const probedCursor = this.probedAgents().find((a) => a.id === "cursor" || a.id === "cursor-agent");
    const map = probedCursor?.modelContexts ?? {};
    const m = String(modelId ?? "").trim();
    const base = this.normalizeCursorBaseModel(m);
    const rawKey = m && Array.isArray(map[m]) ? map[m] : (base && Array.isArray(map[base]) ? map[base] : null);
    let raw = rawKey && rawKey.length > 0 ? rawKey : null;
    if (!raw) {
      const lower = (base || m).toLowerCase();
      if (lower.startsWith("grok-4.7")) raw = ["256k", "500k"];
      else if (lower.startsWith("claude-opus-5") || lower.startsWith("claude-sonnet-5") || lower.startsWith("claude-fable-5") || lower.startsWith("muse-")) {
        raw = ["300k", "1m"];
      } else if (lower.startsWith("gpt-5.")) raw = ["272k", "1m"];
      else if (lower.startsWith("claude-sonnet-4") || lower.startsWith("claude-opus-4-6")) raw = ["200k", "1m"];
      else raw = ["200k", "256k", "272k", "300k", "500k", "1m"];
    }
    const seen = new Set();
    const out = [];
    for (const v of raw) {
      const s = String(v ?? "").trim();
      if (!s || seen.has(s.toLowerCase())) continue;
      seen.add(s.toLowerCase());
      out.push(s);
    }
    return out;
  },

  formatContextLabel(ctx, compact = false) {
    const raw = String(ctx ?? "").trim();
    if (!raw || raw.toLowerCase() === "auto") {
      return compact ? this.tr("Ctx Auto", "Ctx 默认") : this.tr("Auto (default)", "默认（随模型）");
    }
    if (raw.toLowerCase() === "max") {
      return compact ? "Ctx Max" : this.tr("Max (500K / 1M)", "最大上下文 (500K / 1M)");
    }
    const pretty = raw.toUpperCase();
    return compact ? `Ctx ${pretty}` : pretty;
  },

  normalizeStrengthList(items) {
    const out = [];
    const seen = new Set();
    const list = Array.isArray(items) ? items : [items];
    for (const raw of list) {
      for (const part of String(raw ?? "").split(/[,，、;；]+/)) {
        const clean = part.trim().slice(0, 64).trim();
        if (!clean) continue;
        const key = clean.toLowerCase();
        if (!seen.has(key)) {
          seen.add(key);
          out.push(clean);
          if (out.length >= 12) return out;
        }
      }
    }
    return out;
  },

  normalizeEffortValues(rawList) {
    const set = new Set();
    for (const raw of rawList ?? []) {
      const s = String(raw ?? "").trim().toLowerCase();
      if (s === "low" || s === "minimal") set.add("low");
      else if (s === "medium" || s === "med") set.add("medium");
      else if (s === "high") set.add("high");
      else if (s === "xhigh" || s === "extra-high" || s === "extra_high" || s === "max" || s === "ultra") set.add("xhigh");
    }
    return AGENT_EFFORTS.filter((e) => set.has(e));
  },

  supportedEffortsFor(agentId, modelId, probedList = null) {
    const three = ["low", "medium", "high"];
    const four = ["low", "medium", "high", "xhigh"];
    const agents = Array.isArray(probedList) ? probedList : this.probedAgents();
    const canon = this.canonicalFixAgentId(agentId);
    const probed = agents.find((a) => a?.id === agentId || this.canonicalFixAgentId(a?.id) === canon);
    const rawModel = String(modelId ?? "").trim();
    const base = this.normalizeCursorBaseModel(rawModel).toLowerCase();

    // 1. Live probed per-model efforts (e.g. Cursor configOptions / Agy variants).
    const meMap = probed?.modelEfforts ?? {};
    for (const [k, vals] of Object.entries(meMap)) {
      if (k.toLowerCase() === rawModel.toLowerCase() || (base && k.toLowerCase() === base)) {
        const norm = this.normalizeEffortValues(vals);
        if (norm.length > 0) return norm;
      }
    }

    // 2. Model-family reasoning effort capability (3 levels vs 4 levels).
    if (rawModel) {
      let slug = (base || rawModel).toLowerCase();
      const slashIdx = slug.lastIndexOf("/");
      if (slashIdx >= 0) slug = slug.slice(slashIdx + 1);
      const colonIdx = slug.lastIndexOf(":");
      if (colonIdx >= 0) slug = slug.slice(colonIdx + 1);
      if (slug && slug !== "default" && slug !== "auto") {
        const supportsXhigh =
          slug === "opus" ||
          slug === "fable" ||
          slug.includes("opus") ||
          slug.includes("fable") ||
          slug.startsWith("claude-sonnet-5") ||
          slug.startsWith("gpt-6") ||
          /^gpt-5\.[2-9]/.test(slug) ||
          slug.startsWith("o3") ||
          slug.startsWith("o4") ||
          slug.startsWith("grok-4.7") ||
          slug.startsWith("grok-4.8") ||
          slug.startsWith("grok-5") ||
          slug.includes("gemini-4-neon");
        if (supportsXhigh) return four;

        const threeOnly =
          slug === "sonnet" ||
          slug === "haiku" ||
          slug.includes("haiku") ||
          slug.includes("sonnet") ||
          slug.includes("flash") ||
          slug.includes("lite") ||
          slug.includes("mini") ||
          slug.includes("nano") ||
          slug.includes("turbo") ||
          slug.includes("composer") ||
          slug.includes("gemini-2.5") ||
          slug.includes("gemini-3") ||
          slug.includes("gemini-4-carbon") ||
          slug.includes("gemini-4-argon") ||
          slug.includes("grok-4.6") ||
          slug.startsWith("gpt-4") ||
          slug.startsWith("gpt-5.0") ||
          slug.startsWith("gpt-5.1") ||
          slug.includes("glm-") ||
          slug.includes("kimi") ||
          slug.includes("qwen") ||
          slug.includes("deepseek") ||
          slug.includes("doubao");
        if (threeOnly) return three;
      }
    }

    // 3. Probed agent-level efforts fallback.
    const agentNorm = this.normalizeEffortValues(probed?.efforts ?? []);
    if (agentNorm.length > 0) return agentNorm;
    return ["claude", "codex", "cursor", "cursor-agent", "grok", "hermes", "agy", "antigravity"].includes(String(agentId ?? "").toLowerCase())
      ? four
      : three;
  },

  clampEffortFor(agentId, modelId, effort, probedList = null) {
    const allowed = this.supportedEffortsFor(agentId, modelId, probedList);
    const cur = effort ?? "high";
    if (allowed.includes(cur)) return cur;
    if (cur === "xhigh" && allowed.includes("high")) return "high";
    return allowed[allowed.length - 1] ?? "high";
  },
};