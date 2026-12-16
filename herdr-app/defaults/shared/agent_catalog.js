// Shared agent model-catalog helpers for Handoff (Side Chat / Fork / Handoff) and
// Pair Mode: normalize `drove settings` / `drove probe` snapshots, harvest live
// ACP session `config_options` models per machine, merge both, and decide when a
// full `drove probe --refresh` is worth firing.

/** Default raw-session provider key -> preset-key aliases (extendable per mod). */
export const DEFAULT_ACP_ALIAS = {
  antigravity: "agy",
  "cursor-agent": "cursor",
  "grok-build": "grok",
  traecli: "trae",
  traex: "trae",
  "trae-cli": "trae",
  "qoder-cn": "qodercn",
  qoderclicn: "qodercn",
  "qoder-cli-cn": "qodercn",
  "codebuddy-code": "codebuddy",
  cbc: "codebuddy",
  "codebuddy-cli": "codebuddy",
  "dsh-tui": "dsh",
};

const NOISE_MODEL_TOKENS = new Set([
  "default",
  "default:",
  "tip:",
  "tip",
  "you",
  "model",
  "models",
  "id",
  "name",
  "status",
  "none",
  "null",
  "available",
]);

/** True for tokens that leaked from CLI prose (`Tip:`, `Model`, `default`, headings) instead of model IDs. */
export function isNoiseModelId(raw) {
  const s = String(raw ?? "").trim();
  if (!s) return true;
  // Preserve structured JSON-tuple model IDs used by `dsh` (e.g. `["magpie","ergou/grok-4.6"]`).
  if (s.startsWith('["') && s.endsWith("]")) return false;
  const low = s.toLowerCase();
  if (NOISE_MODEL_TOKENS.has(low)) return true;
  if (s.endsWith(":") || s.endsWith(".")) return true;
  if (!/^[a-z0-9]/i.test(s)) return true;
  return false;
}

/** Filters a model list by case-insensitive whitespace-separated tokens (all tokens must match). */
export function filterCatalogModels(models, query) {
  const list = Array.isArray(models) ? models : [];
  const q = String(query ?? "").trim().toLowerCase();
  if (!q) return list;
  const tokens = q.split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return list;
  return list.filter((m) => {
    const low = String(m ?? "").toLowerCase();
    return tokens.every((tok) => low.includes(tok));
  });
}

function effortOptionId(id) {
  return /(^|_)(effort|reasoning|thought|thinking)/.test(id) || id === "effort" || id === "thinking";
}

/**
 * Normalizes a `drove settings` / `drove probe` `agents` array into
 * `{ [id]: { installed, rawModels, models, defaultModel, efforts, defaultEffort, modelEfforts, error } }`,
 * filtering noise model IDs and lowercasing `modelEfforts` keys (original keys kept too).
 */
export function normalizeCatalogMap(rawAgents, aliasMap = {}) {
  const aliases = { ...DEFAULT_ACP_ALIAS, ...(aliasMap ?? {}) };
  const map = {};
  for (const a of Array.isArray(rawAgents) ? rawAgents : []) {
    const rawId = String(a?.id ?? "").trim().toLowerCase();
    if (!rawId) continue;
    const id = String(aliases[rawId] ?? rawId).toLowerCase();
    const rawModels = (Array.isArray(a.models) ? a.models : [])
      .map((m) => String(m ?? "").trim())
      .filter((m) => m && !isNoiseModelId(m));
    const rawEfforts = a.modelEfforts && typeof a.modelEfforts === "object" ? a.modelEfforts : {};
    const modelEfforts = {};
    for (const [k, v] of Object.entries(rawEfforts)) {
      if (!Array.isArray(v)) continue;
      const vals = v.map((x) => String(x ?? "").trim().toLowerCase()).filter(Boolean);
      modelEfforts[String(k).toLowerCase()] = vals;
      if (!Object.prototype.hasOwnProperty.call(modelEfforts, k)) modelEfforts[k] = vals;
    }
    map[id] = {
      installed: a.installed !== undefined ? Boolean(a.installed) : true,
      rawModels,
      models: [...rawModels],
      defaultModel: typeof a.defaultModel === "string" && !isNoiseModelId(a.defaultModel) ? a.defaultModel.trim() : "",
      efforts: (Array.isArray(a.efforts) ? a.efforts : [])
        .map((e) => String(e ?? "").trim().toLowerCase())
        .filter((e) => e && e !== "default"),
      defaultEffort: typeof a.defaultEffort === "string" ? a.defaultEffort.trim().toLowerCase() : "",
      modelEfforts,
      error: typeof a.error === "string" && a.error.trim() ? a.error.trim() : null,
    };
  }
  return map;
}

/**
 * Harvests model/effort catalogs from live ACP sessions (`terminals()`) on one machine:
 * local sessions when `machine` is empty, `machine/...` addresses otherwise.
 */
export function extractLiveAcpCatalog(terminalsList, machine = "", aliasMap = {}) {
  const list = Array.isArray(terminalsList) ? terminalsList : [];
  const catalog = {};
  for (const rec of list) {
    if (!rec) continue;
    const addr = String(rec.address ?? "");
    if (!addr) continue;
    if (!(rec.acp === true || /(?:^|\/)a\d+/.test(addr))) continue;
    if (machine ? !addr.startsWith(`${machine}/`) : addr.includes("/")) continue;
    const rawKey = String(rec.agent || rec.program?.key || rec.report?.app || rec.template || "").toLowerCase();
    if (!rawKey) continue;
    const key = String(aliasMap[rawKey] ?? DEFAULT_ACP_ALIAS[rawKey] ?? rawKey).toLowerCase();
    if (!key) continue;
    const entry = catalog[key] ?? (catalog[key] = {
      installed: true,
      rawModels: [],
      models: [],
      defaultModel: "",
      efforts: [],
      defaultEffort: "",
      modelEfforts: {},
      error: null,
    });
    for (const opt of Array.isArray(rec.config_options) ? rec.config_options : []) {
      if (!opt) continue;
      const oid = String(opt.id ?? "").toLowerCase();
      const ocat = String(opt.category ?? "").toLowerCase();
      if (oid === "model" || ocat === "model") {
        for (const ch of Array.isArray(opt.options) ? opt.options : []) {
          const v = String(ch?.value ?? "").trim();
          if (v && !isNoiseModelId(v) && !entry.rawModels.includes(v)) entry.rawModels.push(v);
        }
        const cur = String(opt.currentValue ?? opt.current_value ?? "").trim();
        if (cur && !isNoiseModelId(cur)) {
          if (!entry.rawModels.includes(cur)) entry.rawModels.push(cur);
          if (!entry.defaultModel) entry.defaultModel = cur;
        }
      } else if (effortOptionId(oid) || ocat === "thought_level" || ocat === "effort") {
        for (const ch of Array.isArray(opt.options) ? opt.options : []) {
          const v = String(ch?.value ?? "").trim().toLowerCase();
          if (v && v !== "default" && !entry.efforts.includes(v)) entry.efforts.push(v);
        }
        const curEff = String(opt.currentValue ?? opt.current_value ?? "").trim().toLowerCase();
        if (curEff && curEff !== "default" && !entry.defaultEffort) entry.defaultEffort = curEff;
      }
    }
    if (entry.rawModels.length === 0 && rec.model) {
      const m = String(rec.model).trim();
      if (m && !isNoiseModelId(m)) {
        entry.rawModels.push(m);
        if (!entry.defaultModel) entry.defaultModel = m;
      }
    }
    entry.models = [...entry.rawModels];
  }
  return catalog;
}

/** Merges a probe/settings catalog with a live-ACP catalog (union of models, noise-filtered). */
export function mergeAgentCatalogs(baseCatalog, liveCatalog) {
  const base = baseCatalog && typeof baseCatalog === "object" ? baseCatalog : {};
  const live = liveCatalog && typeof liveCatalog === "object" ? liveCatalog : {};
  const out = {};
  for (const key of [...new Set([...Object.keys(base), ...Object.keys(live)])]) {
    const b = base[key] ?? null;
    const l = live[key] ?? null;
    const rawModels = [];
    for (const m of [...(b?.rawModels ?? []), ...(l?.rawModels ?? [])]) {
      const v = String(m ?? "").trim();
      if (v && !isNoiseModelId(v) && !rawModels.includes(v)) rawModels.push(v);
    }
    const modelEfforts = { ...(b?.modelEfforts ?? {}) };
    for (const [k, v] of Object.entries(l?.modelEfforts ?? {})) {
      if (Array.isArray(v) && v.length > 0) modelEfforts[k] = v;
    }
    const efforts = [...new Set([...(b?.efforts ?? []), ...(l?.efforts ?? [])])].filter((e) => e && e !== "default");
    out[key] = {
      installed: Boolean(b?.installed) || Boolean(l?.installed),
      rawModels,
      models: [...rawModels],
      defaultModel: String(b?.defaultModel || l?.defaultModel || ""),
      efforts,
      defaultEffort: String(b?.defaultEffort || l?.defaultEffort || ""),
      modelEfforts,
      error: b?.error ?? l?.error ?? null,
    };
  }
  return out;
}

/**
 * True when the snapshot was not a full ACP handshake probe, or when an installed
 * `grok`/`cursor` agent has no error yet still exposes zero models or polluted
 * CLI-header noise tokens from a stale cache.
 */
export function needsCatalogFullProbe(probeSnapshot, catalog) {
  if (!probeSnapshot || typeof probeSnapshot !== "object") return true;
  if (!probeSnapshot.fullProbe) return true;
  if (Array.isArray(probeSnapshot.agents)) {
    for (const rawAgent of probeSnapshot.agents) {
      const rawId = String(rawAgent?.id ?? "").trim().toLowerCase();
      const key = DEFAULT_ACP_ALIAS[rawId] ?? rawId;
      if (key !== "grok" && key !== "cursor") continue;
      if (rawAgent?.installed === false || rawAgent?.error) continue;
      const rawModels = Array.isArray(rawAgent?.models) ? rawAgent.models : [];
      const hasPollutedNoise = rawModels.some((m) => {
        const s = String(m ?? "").trim();
        return Boolean(s) && s.toLowerCase() !== "default" && isNoiseModelId(s);
      });
      if (hasPollutedNoise) return true;
    }
  }
  const cat = catalog && typeof catalog === "object" ? catalog : {};
  for (const key of ["grok", "cursor"]) {
    const entry = cat[key];
    if (!entry || entry.installed === false || entry.error) continue;
    const count = Array.isArray(entry.models) ? entry.models.length : (Array.isArray(entry.rawModels) ? entry.rawModels.length : 0);
    if (count === 0) return true;
  }
  return false;
}
