// Pure view-model helpers for the Cron (定时任务) panel:
// agent model/effort catalog resolution, local natural-language schedule preview,
// and prompt-optimization context formatting.

export const AGENT_CATALOG_KEY = "handoff.agentCatalog";

export const CRON_AGENT_PRESETS = ["claude", "codex", "agy", "zcode", "hermes", "opencode", "cursor", "kimi", "qwen"];

export const AGENT_KEY_ALIAS = {
  "dsh-tui": "dsh",
  "cursor-agent": "cursor",
  "kimi-code": "kimi",
  "qwen-code": "qwen",
  "zcode-cli": "zcode",
};

export const EFFORT_ORDER = [
  "off",
  "disabled",
  "minimal",
  "low",
  "medium",
  "enabled",
  "on",
  "high",
  "xhigh",
  "max",
  "ultra",
];

export function effortLabels(isZh) {
  return {
    "": isZh ? "默认" : "Default",
    off: isZh ? "关闭" : "Off",
    disabled: isZh ? "关闭" : "Off",
    minimal: isZh ? "极低" : "Min",
    low: isZh ? "低" : "Low",
    medium: isZh ? "中" : "Med",
    enabled: isZh ? "开启" : "On",
    on: isZh ? "开启" : "On",
    high: isZh ? "高" : "High",
    xhigh: isZh ? "超高" : "XHigh",
    max: isZh ? "最高" : "Max",
    ultra: isZh ? "极限" : "Ultra",
  };
}

export const CURATED_AGENT_CATALOG = {
  claude: {
    rawModels: ["opus", "sonnet", "haiku", "opusplan", "claude-opus-4-7", "claude-sonnet-4-6", "claude-haiku-4-5"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh", "max"],
    defaultEffort: "",
    modelEfforts: {},
  },
  codex: {
    rawModels: ["gpt-5.4", "gpt-5.3-codex", "gpt-5.2-codex", "o3"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "",
    modelEfforts: {},
  },
  cursor: {
    rawModels: ["auto", "claude-4.6-sonnet-thinking", "gpt-5.4", "gemini-2.5-pro"],
    defaultModel: "",
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "",
    modelEfforts: {},
  },
  kimi: {
    rawModels: ["kimi-k2.5", "kimi-for-coding"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  qwen: {
    rawModels: ["qwen3-coder-plus", "qwen-max"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  dsh: {
    rawModels: ["deepseek-chat", "deepseek-reasoner"],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  glm: {
    rawModels: ["GLM-5.4", "GLM-5.3", "GLM-5.3-Flash", "GLM-5.2", "GLM-5-Turbo"],
    defaultModel: "GLM-5.3",
    efforts: ["low", "high", "max"],
    defaultEffort: "max",
    modelEfforts: {
      "GLM-5.4": ["low", "high", "max"],
      "GLM-5.3": ["low", "high", "max"],
      "GLM-5.3-Flash": ["low", "high", "max"],
      "GLM-5.2": ["disabled", "high", "max"],
      "GLM-5-Turbo": ["disabled", "enabled"],
    },
  },
  zcode: {
    rawModels: ["GLM-5.4", "GLM-5.3", "GLM-5.3-Flash", "GLM-5.2", "GLM-5-Turbo"],
    defaultModel: "GLM-5.3",
    efforts: ["low", "high", "max"],
    defaultEffort: "max",
    modelEfforts: {
      "GLM-5.4": ["low", "high", "max"],
      "GLM-5.3": ["low", "high", "max"],
      "GLM-5.3-Flash": ["low", "high", "max"],
      "GLM-5.2": ["disabled", "high", "max"],
      "GLM-5-Turbo": ["disabled", "enabled"],
    },
  },
  opencode: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  hermes: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
  copilot: {
    rawModels: [],
    defaultModel: "",
    efforts: ["low", "medium", "high"],
    defaultEffort: "",
    modelEfforts: {},
  },
};

export function normalizeAgentKey(raw) {
  const first = String(raw ?? "").trim().split(/\s+/)[0] ?? "";
  const base = first.replace(/^.*[\\/]/, "").replace(/\.(exe|cmd|bat|ps1|sh)$/i, "").toLowerCase();
  return AGENT_KEY_ALIAS[base] ?? base;
}

export function normalizeAgentCatalog(rawAgents) {
  const map = {};
  for (const a of Array.isArray(rawAgents) ? rawAgents : []) {
    const id = normalizeAgentKey(a?.id);
    if (!id) continue;
    const rawModels = Array.isArray(a.models) ? a.models.map((m) => String(m).trim()).filter(Boolean) : [];
    const modelEfforts = a.modelEfforts && typeof a.modelEfforts === "object" ? a.modelEfforts : {};
    const efforts = (Array.isArray(a.efforts) ? a.efforts : [])
      .map((e) => String(e).trim().toLowerCase())
      .filter((e) => e && e !== "default");
    map[id] = {
      rawModels,
      defaultModel: typeof a.defaultModel === "string" ? a.defaultModel.trim() : "",
      efforts,
      defaultEffort: typeof a.defaultEffort === "string" ? a.defaultEffort.trim().toLowerCase() : "",
      modelEfforts,
    };
  }
  return map;
}

export function catalogForPreset(agentCatalog, presetKey, selectedModel = "") {
  const key = normalizeAgentKey(presetKey);
  const live = agentCatalog && typeof agentCatalog === "object" ? agentCatalog[key] : null;
  const fallback = CURATED_AGENT_CATALOG[key] ?? null;
  const rawModels = Array.isArray(live?.rawModels) && live.rawModels.length > 0
    ? live.rawModels
    : (fallback?.rawModels ?? []);
  const modelEfforts = {
    ...(fallback?.modelEfforts ?? {}),
    ...(live?.modelEfforts && typeof live.modelEfforts === "object" ? live.modelEfforts : {}),
  };

  const models = [];
  const seen = new Set();
  for (const raw of rawModels) {
    if (!raw || raw.toLowerCase() === "default") continue;
    if (!seen.has(raw)) {
      seen.add(raw);
      models.push(raw);
    }
  }

  const rawDefault = String(live?.defaultModel || fallback?.defaultModel || "").trim();
  const defaultModel = rawDefault && rawDefault.toLowerCase() !== "default" ? rawDefault : "";

  const cleanSelected = String(selectedModel ?? "").trim() || defaultModel;
  const lookupModelEfforts = (name) => {
    if (!name) return null;
    if (Array.isArray(modelEfforts[name])) return modelEfforts[name];
    const bare = name.includes("/") ? name.slice(name.lastIndexOf("/") + 1) : name;
    if (Array.isArray(modelEfforts[bare])) return modelEfforts[bare];
    const lowerBare = bare.toLowerCase();
    for (const [k, v] of Object.entries(modelEfforts)) {
      if (k.toLowerCase() === lowerBare && Array.isArray(v)) return v;
    }
    return null;
  };
  const matchedPerModel = lookupModelEfforts(cleanSelected);
  const perModelEffs = matchedPerModel
    ? matchedPerModel.map((e) => String(e).toLowerCase()).filter((e) => e && e !== "default")
    : [];
  const baseEffs = Array.isArray(live?.efforts) && live.efforts.length > 0
    ? live.efforts
    : (fallback?.efforts ?? ["low", "medium", "high"]);
  const rawEffs = perModelEffs.length > 0 ? perModelEffs : baseEffs;
  const efforts = [...new Set(rawEffs)].sort((a, b) => {
    const ia = EFFORT_ORDER.indexOf(a);
    const ib = EFFORT_ORDER.indexOf(b);
    return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
  });

  return {
    key,
    models,
    defaultModel,
    efforts,
    defaultEffort: live?.defaultEffort || fallback?.defaultEffort || "",
    modelEfforts,
  };
}

export const SCHEDULE_PRESETS = [
  { label: "Every 5m", zh: "每5分钟", valueEn: "every 5m", valueZh: "每5分钟" },
  { label: "Hourly", zh: "每小时", valueEn: "every 1h", valueZh: "每小时" },
  { label: "Daily 09:00", zh: "每天 09:00", valueEn: "every day at 09:00", valueZh: "每天早上9点" },
  { label: "Workdays 9am", zh: "工作日 9点", valueEn: "weekdays at 9am", valueZh: "每个工作日早上9点" },
  { label: "Mon 9am", zh: "每周一 9点", valueEn: "every monday 9am", valueZh: "每周一早上9点" },
  { label: "In 10m", zh: "10分钟后", valueEn: "in 10m", valueZh: "10分钟后" },
  { label: "Tomorrow 9am", zh: "明天 9点", valueEn: "tomorrow at 9am", valueZh: "明天早上9点" },
];

const FIVE_FIELD_CRON_RE = /^([*\dA-Za-z/, -]+)\s+([*\d/, -]+)\s+([*\d/, -]+)\s+([*\dA-Za-z/, -]+)\s+([*\dA-Za-z/, -]+)$/;
const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?$/i;
const EN_MACRO_RE = /^@(hourly|daily|midnight|weekly|monthly|yearly|annually)$|^(hourly|daily|weekly|monthly|yearly|annually)$/i;
const EN_INTERVAL_RE = /^(?:every\s+)?(?:\d+\s*(?:s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days)|half\s+(?:an\s+)?hour|hour|day)$/i;
const EN_IN_DELAY_RE = /^(?:once\s+)?in\s+(?:\d+\s*(?:s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days)|half\s+(?:an\s+)?hour|an?\s+hour)$/i;
const EN_ONCE_AT_RE = /^once\s+at\s+\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}/i;
const EN_REL_DAY_RE = /^(?:today|tonight|tomorrow)\s+(?:at\s+)?(?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?|noon|midday|midnight)$/i;
const EN_NATURAL_RE = /^(?:every\s+)?(?:day|daily|everyday|morning|afternoon|evening|night|weekday|weekdays|workday|workdays|weekend|weekends|month|monthly|(?:mon|monday|tue|tues|tuesday|wed|weds|wednesday|thu|thur|thurs|thursday|fri|friday|sat|saturday|sun|sunday)(?:\s*(?:[-,]|to|through|and)\s*(?:mon|monday|tue|tues|tuesday|wed|weds|wednesday|thu|thur|thurs|thursday|fri|friday|sat|saturday|sun|sunday))*)\b.*(?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?|noon|midday|midnight)/i;

const ZH_INTERVAL_RE = /^每隔?\s*(?:[\d一二两三四五六七八九十]+|半个?)?\s*(?:秒钟?|分钟?|个?小时|时|天|日)$/;
const ZH_AFTER_RE = /^(?:[\d一二两三四五六七八九十]+|半个?)\s*(?:秒钟?|分钟?|个?小时|时|天|日)\s*(?:之后|以后|后)$/;
const ZH_REL_DAY_RE = /^(?:今天|今日|今晚|明天|明日|明早|明晚|后天)\s*(?:凌晨|清晨|早晨|早上|上午|中午|午后|下午|傍晚|晚上|夜间|夜里)?\s*(?:[\d一二两三四五六七八九十]+(?:[:：]\d{2}|[点时](?:半|一刻|三刻|整|[\d一二两三四五六七八九十]+分?)?)|午夜|正午)/;
const ZH_RECURRING_RE = /^(?:每(?:个?工作日|个?周末|天|日|早|晚|个?月\s*[\d一二三四五六七八九十]+[号日]|(?:周|星期|礼拜)[一二三四五六日天1-7])|(?:工作日|周末|周六日|(?:周|星期|礼拜)[一二三四五六日天1-7])).*(?:[\d一二两三四五六七八九十]+(?:[:：]\d{2}|[点时])|午夜|正午|每(?:隔)?[\d一二两三四五六七八九十半])/;

/**
 * Lightweight zero-latency schedule classifier for live UI feedback as the user types.
 * Returns `{ status: "empty" | "recognized" | "needs_ai", label: string }`.
 */
export function previewScheduleInput(raw, isZh) {
  const s = String(raw ?? "").trim();
  if (!s) {
    return { status: "empty", label: "" };
  }
  const parts = s.split(/\s+/);
  if (parts.length === 5 && FIVE_FIELD_CRON_RE.test(s) && parts.every((p) => /^[*\dA-Za-z/,-]+$/.test(p))) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? `标准 Cron 表达式：${s}` : `5-field Cron: ${s}`,
    };
  }
  if (EN_MACRO_RE.test(s)) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? `内置周期别名：${s}` : `Cron alias: ${s}`,
    };
  }
  if (ISO_TS_RE.test(s) || EN_ONCE_AT_RE.test(s)) {
    return {
      status: "recognized",
      kind: "once",
      label: isZh ? "一次性定时（指定时间）" : "One-shot timestamp",
    };
  }
  if (EN_INTERVAL_RE.test(s) || ZH_INTERVAL_RE.test(s)) {
    return {
      status: "recognized",
      kind: "interval",
      label: isZh ? "周期间隔调度（可直接保存）" : "Recurring interval (ready)",
    };
  }
  if (EN_IN_DELAY_RE.test(s) || ZH_AFTER_RE.test(s) || EN_REL_DAY_RE.test(s) || ZH_REL_DAY_RE.test(s)) {
    return {
      status: "recognized",
      kind: "once",
      label: isZh ? "一次性自然语言定时（可直接保存）" : "One-shot natural language (ready)",
    };
  }
  if (EN_NATURAL_RE.test(s) || ZH_RECURRING_RE.test(s)) {
    return {
      status: "recognized",
      kind: "cron",
      label: isZh ? "自然语言周期调度（可直接保存）" : "Natural language schedule (ready)",
    };
  }
  return {
    status: "needs_ai",
    kind: null,
    label: isZh
      ? "自由自然语言描述：点击「AI 优化」预览解析结果，或提交时自动解析"
      : "Free-form description: click \"AI Optimize\" to preview, or submit to parse with AI",
  };
}

export function buildCronPromptContext({ kind, agent, model, effort, schedule, cwd, name }) {
  const parts = ["scheduled_task(cron)", "unattended"];
  if (kind) parts.push(`kind=${kind}`);
  if (agent) parts.push(`agent=${agent}`);
  if (model) parts.push(`model=${model}`);
  if (effort) parts.push(`effort=${effort}`);
  if (schedule) parts.push(`schedule=${schedule}`);
  if (name) parts.push(`name=${name}`);
  if (cwd) parts.push(`cwd=${cwd}`);
  return parts.join(" · ");
}
